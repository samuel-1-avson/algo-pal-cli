//! Yahoo Finance chart v8 adapter, gated behind `unofficial-sources`.
//!
//! Yahoo Finance is **unofficial**: there is no documented public API and its
//! terms forbid automated collection without permission. The adapter is compiled
//! only with the `unofficial-sources` feature (off by default), identifies
//! itself with a neutral `algopal/0.1` user agent, sends no cookie and no crumb,
//! and never pretends the data is licensed. See [`YAHOO_DISCLAIMER`].
//!
//! # Endpoint
//!
//! `GET {base}/v8/finance/chart/{symbol}` with `interval`, a `range` (named
//! ranges such as `5d` or `730d`) or an explicit `period1`/`period2` pair,
//! `includePrePost=false`, and `events=div,split`. Responses carry
//! `chart.result[0].timestamp` in **epoch seconds** plus parallel
//! `indicators.quote[0].{open,high,low,close,volume}` arrays. The endpoint needs
//! no authentication; the cookie/crumb dance belongs to the quote endpoints
//! this adapter does not call.
//!
//! # Invariants
//!
//! - **Symbols are an explicit table, never a fuzzy match** (audit L3). An
//!   unknown internal symbol fails with [`crate::DataError::InvalidRequest`]
//!   before any request is sent.
//! - **Prices are exact.** JSON numbers are converted through their shortest
//!   round-trip decimal text into [`ap_core::Price`]/[`ap_core::Qty`]; no price
//!   is ever represented as `f64` in this adapter.
//! - **Only closed bars.** A row is kept only when
//!   [`crate::Bar::is_closed`] is true for the caller-supplied clock, and only
//!   when it opens inside the instrument's session.
//! - **4h is derived, not fetched.** Yahoo has no 4h interval, so [`H4`] is
//!   built from 1h bars by [`aggregate_session_4h`]: buckets are anchored at the
//!   session open and never merge across the session close, an overnight gap, a
//!   weekend, or a DST transition (audit L2). The pure aggregator can produce a
//!   shorter final bucket for research, but [`YahooChart::backfill`] rejects H4
//!   for session-bound instruments (US equities and CME futures) because a
//!   2.5 h or 3 h tail is not a 4 h bar.
//! - **Politeness is enforced in code.** Requests are serialized, spaced by at
//!   least [`DEFAULT_MIN_SPACING`], retried only on HTTP 429/999 with
//!   `Retry-After` or exponential backoff, and the adapter disables itself for
//!   the rest of the session after repeated throttles.
//!
//! [`H4`]: ap_core::Timeframe::H4

#![allow(clippy::module_name_repetitions)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Clock, Price, Qty, WallClock};
use async_trait::async_trait;
use jiff::civil::{Time, Weekday, time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use reqwest::{Client, Response, Url};
use serde::Deserialize;
use serde_json::Number;
use tokio::sync::{Mutex, mpsc, watch};
use tracing::warn;

use crate::source::{DataError, MarketDataSource};
use crate::types::{BackfillRequest, Bar, BookSnapshot, Capabilities, Capability, MarketEvent};

/// Base URL of the public chart endpoint.
pub const YAHOO_BASE: &str = "https://query1.finance.yahoo.com";

/// Path prefix of the chart endpoint, appended to [`YAHOO_BASE`].
pub const YAHOO_CHART_PATH: &str = "/v8/finance/chart";

/// Neutral user agent sent with every request; no browser impersonation.
pub const YAHOO_USER_AGENT: &str = "algopal/0.1";

/// Per-request timeout. Every external call needs one.
pub const YAHOO_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// TCP/TLS connect timeout, shorter than the whole-request budget.
const YAHOO_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Minimum spacing between request starts, in addition to serialization.
pub const DEFAULT_MIN_SPACING: Duration = Duration::from_millis(500);

/// Attempts per request, including the first one, before the throttle is
/// surfaced to the caller.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;

/// Base delay of the exponential backoff applied on HTTP 429/999.
pub const DEFAULT_BASE_BACKOFF: Duration = Duration::from_secs(1);

/// Ceiling for a single backoff or `Retry-After` sleep.
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Consecutive throttle responses that disable the adapter for this session.
pub const DEFAULT_THROTTLE_STREAK_LIMIT: u32 = 3;

/// One-time warning emitted the first time an adapter is constructed.
///
/// Yahoo is not a licensed venue and its terms restrict automated collection.
/// Callers must not redistribute the data and must not use a Yahoo quote as a
/// fill price when a licensed venue quote exists.
pub const YAHOO_DISCLAIMER: &str = "Yahoo Finance chart data is unofficial and restricted by Yahoo's terms of service; do not redistribute it, and never use it as a fill price when a licensed venue quote exists";

/// Cap on how much of a failed response body is read, in bytes.
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// Milliseconds in one hour, the Yahoo chart granularity used by [`H4`].
const HOUR_MILLIS: i64 = 3_600_000;

/// Milliseconds in one 4h bucket.
const FOUR_HOUR_MILLIS: i64 = 4 * HOUR_MILLIS;

/// Rows older than this are outside the venue's 1h horizon.
const H1_LOOKBACK_SECONDS: i64 = 730 * 86_400;

/// Rows older than this are outside the venue's 1m horizon.
const M1_LOOKBACK_SECONDS: i64 = 7 * 86_400;

/// Rows older than this are outside the venue's 5m/15m horizon.
const INTRADAY_LOOKBACK_SECONDS: i64 = 60 * 86_400;

/// Set once, the first time an adapter warns.
static WARNED: AtomicBool = AtomicBool::new(false);

/// A Yahoo instrument mapping plus the calendar its 4h buckets follow.
///
/// `symbol` is the internal Algo Pal symbol, `yahoo` is the exact request
/// symbol stored in the registry, and `canonical` is the `meta.symbol` Yahoo is
/// observed to echo back. `JPY=X` echoes `JPY=X`; `CHF=X` canonicalises to
/// `USDCHF=X`. The response must match one of the two, otherwise the adapter
/// fails closed rather than accept a different instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YahooInstrument {
    /// Internal Algo Pal symbol, for example `SPY` or `BTC/USD`.
    pub symbol: &'static str,
    /// Exact symbol sent to Yahoo, for example `^GSPC` or `EURUSD=X`.
    pub yahoo: &'static str,
    /// `meta.symbol` Yahoo is observed to return for [`Self::yahoo`].
    pub canonical: &'static str,
    /// Session calendar used for 4h aggregation and session filtering.
    pub session: YahooSession,
}

impl YahooInstrument {
    /// Returns `true` when `meta.symbol` identifies this instrument.
    #[must_use]
    pub fn accepts_meta_symbol(&self, symbol: &str) -> bool {
        symbol == self.yahoo || symbol == self.canonical
    }
}

/// Explicit internal-symbol to Yahoo-symbol table.
///
/// Only symbols verified against the public chart endpoint are listed; the
/// registry stores the Yahoo spelling verbatim and never constructs it from a
/// base/quote pair. Matching is exact and case-sensitive.
pub const YAHOO_INSTRUMENTS: &[YahooInstrument] = &[
    YahooInstrument {
        symbol: "AAPL",
        yahoo: "AAPL",
        canonical: "AAPL",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "AUD/USD",
        yahoo: "AUDUSD=X",
        canonical: "AUDUSD=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "BTC/USD",
        yahoo: "BTC-USD",
        canonical: "BTC-USD",
        session: YahooSession::Crypto24x7,
    },
    YahooInstrument {
        symbol: "ETH/USD",
        yahoo: "ETH-USD",
        canonical: "ETH-USD",
        session: YahooSession::Crypto24x7,
    },
    YahooInstrument {
        symbol: "EUR/GBP",
        yahoo: "EURGBP=X",
        canonical: "EURGBP=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "EUR/USD",
        yahoo: "EURUSD=X",
        canonical: "EURUSD=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "GBP/JPY",
        yahoo: "GBPJPY=X",
        canonical: "GBPJPY=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "GBP/USD",
        yahoo: "GBPUSD=X",
        canonical: "GBPUSD=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "NDX",
        yahoo: "^NDX",
        canonical: "^NDX",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "NVDA",
        yahoo: "NVDA",
        canonical: "NVDA",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "QQQ",
        yahoo: "QQQ",
        canonical: "QQQ",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "SOL/USD",
        yahoo: "SOL-USD",
        canonical: "SOL-USD",
        session: YahooSession::Crypto24x7,
    },
    YahooInstrument {
        symbol: "SPX",
        yahoo: "^GSPC",
        canonical: "^GSPC",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "SPY",
        yahoo: "SPY",
        canonical: "SPY",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "USD/CAD",
        yahoo: "CAD=X",
        canonical: "CAD=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "USD/CHF",
        yahoo: "CHF=X",
        canonical: "USDCHF=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "USD/JPY",
        yahoo: "JPY=X",
        canonical: "JPY=X",
        session: YahooSession::FxWeek,
    },
    YahooInstrument {
        symbol: "VIX",
        yahoo: "^VIX",
        canonical: "^VIX",
        session: YahooSession::UsEquities,
    },
    YahooInstrument {
        symbol: "WTI/USD",
        yahoo: "CL=F",
        canonical: "CL=F",
        session: YahooSession::CmeFutures,
    },
    YahooInstrument {
        symbol: "XAG/USD",
        yahoo: "SI=F",
        canonical: "SI=F",
        session: YahooSession::CmeFutures,
    },
    YahooInstrument {
        symbol: "XAU/USD",
        yahoo: "GC=F",
        canonical: "GC=F",
        session: YahooSession::CmeFutures,
    },
];

/// Resolves an internal symbol through [`YAHOO_INSTRUMENTS`].
///
/// Matching is exact; there is no trimming, case folding, or fuzzy fallback.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] for a symbol that is not in the table.
/// This happens before any network request.
pub fn yahoo_instrument(symbol: &str) -> Result<&'static YahooInstrument, DataError> {
    YAHOO_INSTRUMENTS
        .iter()
        .find(|instrument| instrument.symbol == symbol)
        .ok_or_else(|| DataError::InvalidRequest {
            field: "symbol",
            reason: format!("{symbol:?} is not in the Yahoo symbol map"),
        })
}

/// Session calendar used to anchor 4h buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum YahooSession {
    /// Crypto: 24 hours a day, buckets anchored at 00:00 UTC.
    Crypto24x7,
    /// US equities and ETFs: 09:30–16:00 `America/New_York`, Monday–Friday.
    UsEquities,
    /// CME futures: 17:00–16:00 `America/Chicago`, Sunday–Friday, with the
    /// 16:00–17:00 daily maintenance break excluded.
    CmeFutures,
    /// FX: Sunday 17:00 to Friday 17:00 `America/New_York`.
    FxWeek,
}

impl YahooSession {
    /// Whether a strict 4h series is defined for this session.
    ///
    /// A 4h bucket must divide the session cleanly. US equities (390 minutes)
    /// and CME futures (23 hours with a maintenance break) do not, so the
    /// adapter offers 1h/1d for them and rejects H4 rather than emitting a
    /// mislabeled short bar. Crypto 24/7 and the FX week do divide cleanly.
    #[must_use]
    pub const fn supports_4h(self) -> bool {
        matches!(self, Self::Crypto24x7 | Self::FxWeek)
    }

    /// A short, stable label for diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crypto24x7 => "crypto 24/7",
            Self::UsEquities => "US equities",
            Self::CmeFutures => "CME futures",
            Self::FxWeek => "FX week",
        }
    }

    /// The explicit calendar data for this session.
    #[must_use]
    pub fn spec(self) -> SessionSpec {
        match self {
            Self::Crypto24x7 => SessionSpec {
                timezone: "UTC",
                open: time(0, 0, 0, 0),
                close: time(0, 0, 0, 0),
                all_day: true,
            },
            Self::UsEquities => SessionSpec {
                timezone: "America/New_York",
                open: time(9, 30, 0, 0),
                close: time(16, 0, 0, 0),
                all_day: false,
            },
            Self::CmeFutures => SessionSpec {
                timezone: "America/Chicago",
                open: time(17, 0, 0, 0),
                close: time(16, 0, 0, 0),
                all_day: false,
            },
            Self::FxWeek => SessionSpec {
                timezone: "America/New_York",
                open: time(17, 0, 0, 0),
                close: time(17, 0, 0, 0),
                all_day: false,
            },
        }
    }

    /// Returns the `[open, close)` window containing `instant`, if any.
    ///
    /// The window is computed in the session's own IANA time zone, so a DST
    /// transition changes the UTC offset of the open without changing the local
    /// 09:30 (or 17:00) anchor. Instants in an overnight gap, a weekend, or a
    /// daily maintenance break return `None`.
    #[must_use]
    pub fn window(self, instant: Timestamp) -> Option<(Timestamp, Timestamp)> {
        let spec = self.spec();
        match self {
            Self::Crypto24x7 => {
                let date = instant.to_zoned(TimeZone::UTC).date();
                let open = date.to_zoned(TimeZone::UTC).ok()?.timestamp();
                let close = add_hours(open, 24)?;
                Some((open, close))
            }
            Self::UsEquities => {
                let zone = TimeZone::get(spec.timezone).ok()?;
                let local = instant.to_zoned(zone.clone());
                let date = local.date();
                if matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday) {
                    return None;
                }
                let open = date
                    .at(9, 30, 0, 0)
                    .to_zoned(zone.clone())
                    .ok()?
                    .timestamp();
                let close = date.at(16, 0, 0, 0).to_zoned(zone).ok()?.timestamp();
                (open <= instant && instant < close).then_some((open, close))
            }
            Self::CmeFutures => {
                let zone = TimeZone::get(spec.timezone).ok()?;
                let local = instant.to_zoned(zone.clone());
                let date = local.date();
                let open_date = if local.time() >= spec.open {
                    date
                } else {
                    date.yesterday().ok()?
                };
                // The exchange is closed from Friday 16:00 to Sunday 17:00, so
                // a session may only open Sunday through Thursday.
                if !matches!(
                    open_date.weekday(),
                    Weekday::Sunday
                        | Weekday::Monday
                        | Weekday::Tuesday
                        | Weekday::Wednesday
                        | Weekday::Thursday
                ) {
                    return None;
                }
                let open = open_date.at(17, 0, 0, 0).to_zoned(zone).ok()?.timestamp();
                let close = add_hours(open, 23)?;
                (open <= instant && instant < close).then_some((open, close))
            }
            Self::FxWeek => {
                let zone = TimeZone::get(spec.timezone).ok()?;
                let local = instant.to_zoned(zone.clone());
                let date = local.date();
                let days_since_sunday = i64::from(date.weekday().to_sunday_zero_offset());
                let mut sunday = date
                    .checked_sub(SignedDuration::from_hours(24 * days_since_sunday))
                    .ok()?;
                let mut open = sunday
                    .at(17, 0, 0, 0)
                    .to_zoned(zone.clone())
                    .ok()?
                    .timestamp();
                if instant < open {
                    sunday = sunday
                        .checked_sub(SignedDuration::from_hours(24 * 7))
                        .ok()?;
                    open = sunday.at(17, 0, 0, 0).to_zoned(zone).ok()?.timestamp();
                }
                let close = add_hours(open, 24 * 5)?;
                (open <= instant && instant < close).then_some((open, close))
            }
        }
    }
}

/// Explicit calendar values behind a [`YahooSession`].
///
/// Times are local civil times in [`Self::timezone`]. `all_day` means the venue
/// trades around the clock and every UTC day is one session; the equity, futures,
/// and FX sessions are bounded and return `None` outside their window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionSpec {
    /// IANA time-zone name the open/close times are expressed in.
    pub timezone: &'static str,
    /// Local session open time.
    pub open: Time,
    /// Local session close time.
    pub close: Time,
    /// Whether the venue trades 24/7.
    pub all_day: bool,
}

/// Named ranges accepted by the chart endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum YahooRange {
    /// One day.
    D1,
    /// Five days.
    D5,
    /// One month.
    M1,
    /// Three months.
    M3,
    /// Six months.
    M6,
    /// One year.
    Y1,
    /// Two years.
    Y2,
    /// Five years.
    Y5,
    /// Ten years.
    Y10,
    /// Year to date.
    Ytd,
    /// All available history.
    Max,
}

impl YahooRange {
    /// The wire spelling of the range.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::D1 => "1d",
            Self::D5 => "5d",
            Self::M1 => "1mo",
            Self::M3 => "3mo",
            Self::M6 => "6mo",
            Self::Y1 => "1y",
            Self::Y2 => "2y",
            Self::Y5 => "5y",
            Self::Y10 => "10y",
            Self::Ytd => "ytd",
            Self::Max => "max",
        }
    }
}

/// Rate-limit and retry policy for [`YahooChart`].
///
/// The defaults are the production policy; tests override them to keep the
/// suite fast. Exponential backoff sleeps are capped by [`Self::max_backoff`];
/// a server `Retry-After` above it disables the adapter instead of retrying
/// earlier than the server asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YahooPacing {
    /// Minimum time between the starts of two requests.
    pub min_spacing: Duration,
    /// Attempts per request, including the first; values below 1 are treated
    /// as 1.
    pub max_attempts: u32,
    /// Base delay of the exponential backoff on HTTP 429/999.
    pub base_backoff: Duration,
    /// Ceiling for one exponential-backoff sleep. A `Retry-After` above this
    /// ceiling disables the adapter for the session rather than retrying early.
    pub max_backoff: Duration,
    /// Consecutive throttle responses that disable the adapter for the rest of
    /// the session; values below 1 are treated as 1.
    pub throttle_streak_limit: u32,
}

impl Default for YahooPacing {
    fn default() -> Self {
        Self {
            min_spacing: DEFAULT_MIN_SPACING,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            base_backoff: DEFAULT_BASE_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
            throttle_streak_limit: DEFAULT_THROTTLE_STREAK_LIMIT,
        }
    }
}

/// Yahoo chart v8 adapter.
///
/// Unofficial and feature-gated; see the module documentation. The adapter is
/// stateless on the wire (public `GET`, no cookie, no crumb) but owns a
/// request gate so concurrent callers cannot exceed the politeness policy.
#[derive(Debug)]
pub struct YahooChart {
    base_url: String,
    client: Client,
    clock: Arc<dyn Clock>,
    pacing: YahooPacing,
    gate: Mutex<Gate>,
}

/// Mutable request-gate state, held for the duration of one HTTP exchange.
#[derive(Debug)]
struct Gate {
    last_started: Option<std::time::Instant>,
    throttle_streak: u32,
    disabled: bool,
}

impl YahooChart {
    /// Creates an adapter for the production chart endpoint.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed
    /// (for example a broken TLS backend).
    pub fn new() -> Result<Self, DataError> {
        Self::with_base_url(YAHOO_BASE)
    }

    /// Creates an adapter for `base_url`, used by tests and by configuration.
    ///
    /// A trailing `/` is trimmed so the chart path is built once.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed.
    pub fn with_base_url(base_url: impl Into<String>) -> Result<Self, DataError> {
        warn_once();
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: build_client()?,
            clock: Arc::new(WallClock),
            pacing: YahooPacing::default(),
            gate: Mutex::new(Gate {
                last_started: None,
                throttle_streak: 0,
                disabled: false,
            }),
        })
    }

    /// Replaces the clock; the seam tests use to pin `now`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the rate-limit policy.
    #[must_use]
    pub fn with_pacing(mut self, pacing: YahooPacing) -> Self {
        self.pacing = pacing;
        self
    }

    /// The configured base URL, without a trailing slash.
    #[must_use]
    pub const fn base_url(&self) -> &str {
        self.base_url.as_str()
    }

    /// Fetches a named range of closed bars.
    ///
    /// This is a convenience over [`MarketDataSource::backfill`] for research
    /// callers that think in Yahoo's own ranges. `timeframe` behaves exactly as
    /// in `backfill`, including session-anchored 4h aggregation.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] for an unmapped symbol or an
    /// unsupported timeframe before any request, [`DataError::Venue`] for an
    /// HTTP or venue error, and [`DataError::Protocol`] for a payload that does
    /// not match the chart contract.
    pub async fn fetch_range(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        range: YahooRange,
    ) -> Result<Vec<Bar>, DataError> {
        let instrument = yahoo_instrument(symbol)?;
        ensure_timeframe_supported(instrument, timeframe)?;
        let interval = yahoo_interval(timeframe).ok_or_else(|| DataError::InvalidRequest {
            field: "timeframe",
            reason: format!("{timeframe:?} is not a Yahoo chart interval"),
        })?;
        let query = ChartQuery::range(interval, range);
        let result = self.fetch_chart(instrument, &query).await?;
        self.normalize(&result, instrument, timeframe)
    }

    /// Fetches `result[0]` for `instrument` and `query`.
    async fn fetch_chart(
        &self,
        instrument: &YahooInstrument,
        query: &ChartQuery,
    ) -> Result<ChartResult, DataError> {
        let url = self.chart_url(instrument.yahoo)?;
        let (status, body) = self.request_chart(url, query).await?;

        if !(200..=299).contains(&status) {
            return Err(DataError::Venue {
                venue: ProviderId::YahooFinance,
                message: http_error_message(status, &body),
            });
        }

        let envelope: ChartEnvelope =
            serde_json::from_str(&body).map_err(|error| DataError::Protocol {
                message: format!("chart payload: {error}"),
            })?;
        unwrap_chart(envelope)
    }

    /// Parses, session-filters, and (for 4h) aggregates one response.
    fn normalize(
        &self,
        result: &ChartResult,
        instrument: &YahooInstrument,
        requested: Timeframe,
    ) -> Result<Vec<Bar>, DataError> {
        let now = self.clock.now();
        let source = source_timeframe(requested);
        let bars = parse_chart(result, instrument, source, now)?;
        if requested == Timeframe::H4 {
            return aggregate_session_4h(&bars, instrument.session, now);
        }
        let mut bars = bars;
        session_filter(&mut bars, instrument.session);
        Ok(bars)
    }

    /// Builds `{base}/v8/finance/chart/{symbol}` with the symbol encoded as one
    /// path segment (carets, equals signs, and dashes included).
    fn chart_url(&self, yahoo_symbol: &str) -> Result<Url, DataError> {
        let mut url =
            Url::parse(&format!("{}{YAHOO_CHART_PATH}/", self.base_url)).map_err(|_| {
                DataError::InvalidRequest {
                    field: "baseUrl",
                    reason: "is not a valid absolute URL".to_owned(),
                }
            })?;
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| DataError::InvalidRequest {
                field: "baseUrl",
                reason: "cannot be a base for path segments".to_owned(),
            })?;
        segments.pop_if_empty();
        segments.push(yahoo_symbol);
        drop(segments);
        Ok(url)
    }

    /// Sends one chart request under the pacing and circuit-breaker policy and
    /// reads its body while the gate is still held, so exactly one HTTP
    /// exchange (headers and body) is in flight at a time.
    async fn request_chart(
        &self,
        mut url: Url,
        query: &ChartQuery,
    ) -> Result<(u16, String), DataError> {
        url.query_pairs_mut().extend_pairs(query.params());

        let mut gate = self.gate.lock().await;
        if gate.disabled {
            return Err(disabled_error());
        }

        let attempts = self.pacing.max_attempts.max(1);
        for attempt in 0..attempts {
            if let Some(last) = gate.last_started {
                let elapsed = last.elapsed();
                if elapsed < self.pacing.min_spacing {
                    tokio::time::sleep(self.pacing.min_spacing.saturating_sub(elapsed)).await;
                }
            }
            gate.last_started = Some(std::time::Instant::now());

            let response = self
                .client
                .get(url.clone())
                .send()
                .await
                .map_err(|error| transport_error(&error))?;
            let status = response.status().as_u16();

            if status == 429 || status == 999 {
                gate.throttle_streak = gate.throttle_streak.saturating_add(1);
                if gate.throttle_streak >= self.pacing.throttle_streak_limit.max(1) {
                    gate.disabled = true;
                }
                if gate.disabled || attempt + 1 >= attempts {
                    return Err(throttle_error(status, gate.disabled));
                }
                let wait = match retry_after(&response) {
                    Some(delay) if delay > self.pacing.max_backoff => {
                        // Never retry earlier than the server asked; a demand
                        // beyond the ceiling disables the adapter instead.
                        gate.disabled = true;
                        return Err(disabled_error());
                    }
                    Some(delay) => delay,
                    None => self.backoff(attempt),
                };
                tokio::time::sleep(wait).await;
                continue;
            }

            gate.throttle_streak = 0;
            let body = response.text().await.map_err(|_| DataError::Venue {
                venue: ProviderId::YahooFinance,
                message: "chart response body could not be read".to_owned(),
            })?;
            return Ok((status, body));
        }

        // `max_attempts` is at least one, so the loop always returns above.
        Err(DataError::Protocol {
            message: "chart request loop exited without a result".to_owned(),
        })
    }

    /// Exponential backoff for `attempt` (zero-based), capped by the policy.
    fn backoff(&self, attempt: u32) -> Duration {
        let factor = 1_u32 << attempt.min(16);
        self.pacing
            .base_backoff
            .saturating_mul(factor)
            .min(self.pacing.max_backoff)
    }
}

#[async_trait]
impl MarketDataSource for YahooChart {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: false,
            trades: false,
            streaming: false,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: true,
        }
    }

    /// Always fails: the chart endpoint is request/response only.
    async fn subscribe(
        &self,
        _symbols: &[String],
        _sink: mpsc::Sender<MarketEvent>,
        _shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Streaming,
        })
    }

    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        request.validate()?;
        let instrument = yahoo_instrument(&request.symbol)?;
        ensure_timeframe_supported(instrument, request.timeframe)?;
        let interval =
            yahoo_interval(request.timeframe).ok_or_else(|| DataError::InvalidRequest {
                field: "timeframe",
                reason: format!("{:?} is not a Yahoo chart interval", request.timeframe),
            })?;

        let end_seconds = request.end.as_second();
        let mut start_seconds = request.start.as_second();
        if let Some(lookback) = lookback_seconds(interval) {
            // Yahoo caps intraday history relative to now (1h: 730 days,
            // 1m: 7 days, 5m/15m: 60 days). Ask for the newest slice it can
            // serve; the `[start, end)` filter below still decides what the
            // caller receives.
            let horizon = self.clock.now().as_second().saturating_sub(lookback);
            if end_seconds <= horizon {
                return Ok(Vec::new());
            }
            start_seconds = start_seconds.max(horizon);
        }
        if start_seconds >= end_seconds {
            return Ok(Vec::new());
        }

        let query = ChartQuery::periods(interval, start_seconds, end_seconds);
        let result = self.fetch_chart(instrument, &query).await?;
        let mut bars = self.normalize(&result, instrument, request.timeframe)?;
        bars.retain(|bar| bar.open_time >= request.start && bar.open_time < request.end);
        if let Some(max_bars) = request.max_bars
            && bars.len() > max_bars
        {
            let excess = bars.len() - max_bars;
            bars.drain(..excess);
        }
        Ok(bars)
    }

    /// Always fails: Yahoo's chart endpoint has no order book.
    async fn snapshot_book(&self, _symbol: &str, _depth: usize) -> Result<BookSnapshot, DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Book,
        })
    }
}

/// Rejects a timeframe that the instrument's session cannot define.
fn ensure_timeframe_supported(
    instrument: &YahooInstrument,
    timeframe: Timeframe,
) -> Result<(), DataError> {
    if timeframe == Timeframe::H4 && !instrument.session.supports_4h() {
        return Err(DataError::InvalidRequest {
            field: "timeframe",
            reason: format!(
                "4h is not defined for the {} session of {}; use 1h or 1d",
                instrument.session.as_str(),
                instrument.symbol
            ),
        });
    }
    Ok(())
}

/// Aggregates closed 1h bars into session-anchored 4h bars.
///
/// Buckets are anchored at each session's open, not at midnight and not at the
/// first returned bar. A bucket never crosses the session close, an overnight
/// gap, a weekend, or a DST transition because every constituent bar is mapped
/// to the session window that contains it. A session's final bucket may be
/// shorter than four hours (US equities: `13:30–16:00`); it is emitted only
/// when every constituent 60m bar is present and the bucket end is `<= now`.
/// A bucket with a missing bar is a gap, not a shorter bar.
///
/// `now` is the caller-supplied venue clock; nothing here reads the wall clock.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] when an input bar is not a 1h bar, and
/// [`DataError::Protocol`] when a volume sum overflows.
pub fn aggregate_session_4h(
    bars: &[Bar],
    session: YahooSession,
    now: Timestamp,
) -> Result<Vec<Bar>, DataError> {
    if bars.iter().any(|bar| bar.timeframe != Timeframe::H1) {
        return Err(DataError::InvalidRequest {
            field: "bars",
            reason: "aggregate_session_4h accepts only 1h bars".to_owned(),
        });
    }

    let mut hourly: Vec<&Bar> = bars.iter().collect();
    hourly.sort_by_key(|bar| bar.open_time);

    let mut out = Vec::new();
    let mut members: Vec<&Bar> = Vec::new();
    let mut current: Option<(Timestamp, Timestamp)> = None;

    for bar in hourly {
        if !bar.is_closed(now) {
            continue;
        }
        let Some((session_open, session_close)) = session.window(bar.open_time) else {
            continue;
        };
        let Some((bucket_open, bucket_end)) =
            bucket_bounds(session_open, session_close, bar.open_time)
        else {
            continue;
        };
        if current != Some((bucket_open, bucket_end)) {
            if let Some((previous_open, previous_end)) = current.take() {
                if let Some(bar) = finish_bucket(&members, previous_open, previous_end, now)? {
                    out.push(bar);
                }
                members.clear();
            }
            current = Some((bucket_open, bucket_end));
        }
        members.push(bar);
    }
    if let Some((bucket_open, bucket_end)) = current
        && let Some(bar) = finish_bucket(&members, bucket_open, bucket_end, now)?
    {
        out.push(bar);
    }
    Ok(out)
}

/// Computes the 4h bucket containing `bar_open` within one session.
fn bucket_bounds(
    session_open: Timestamp,
    session_close: Timestamp,
    bar_open: Timestamp,
) -> Option<(Timestamp, Timestamp)> {
    let offset = bar_open
        .as_millisecond()
        .checked_sub(session_open.as_millisecond())?;
    let length = session_close
        .as_millisecond()
        .checked_sub(session_open.as_millisecond())?;
    if offset < 0 || offset >= length {
        return None;
    }
    let index = offset / FOUR_HOUR_MILLIS;
    let bucket_open_millis = session_open
        .as_millisecond()
        .checked_add(index.checked_mul(FOUR_HOUR_MILLIS)?)?;
    let bucket_end_millis = bucket_open_millis
        .checked_add(FOUR_HOUR_MILLIS)?
        .min(session_close.as_millisecond());
    Some((
        Timestamp::from_millisecond(bucket_open_millis).ok()?,
        Timestamp::from_millisecond(bucket_end_millis).ok()?,
    ))
}

/// Emits one 4h bar when the bucket is complete and closed.
fn finish_bucket(
    members: &[&Bar],
    bucket_open: Timestamp,
    bucket_end: Timestamp,
    now: Timestamp,
) -> Result<Option<Bar>, DataError> {
    if bucket_end > now {
        return Ok(None);
    }
    let duration = bucket_end
        .as_millisecond()
        .checked_sub(bucket_open.as_millisecond())
        .ok_or_else(|| DataError::Protocol {
            message: "4h bucket has a reversed range".to_owned(),
        })?;
    if duration <= 0 {
        return Ok(None);
    }
    let expected = usize::try_from((duration + HOUR_MILLIS - 1) / HOUR_MILLIS).map_err(|_| {
        DataError::Protocol {
            message: "4h bucket is too long to aggregate".to_owned(),
        }
    })?;
    if members.len() != expected {
        return Ok(None);
    }
    for (index, bar) in members.iter().enumerate() {
        let offset = i64::try_from(index)
            .ok()
            .and_then(|index| index.checked_mul(HOUR_MILLIS))
            .ok_or_else(|| DataError::Protocol {
                message: "4h bucket index overflowed".to_owned(),
            })?;
        if bar.open_time.as_millisecond() != bucket_open.as_millisecond() + offset {
            return Ok(None);
        }
    }

    let Some(first) = members.first() else {
        return Ok(None);
    };
    let Some(last) = members.last() else {
        return Ok(None);
    };
    let mut volume = Qty::ZERO;
    for member in members {
        volume = volume
            .checked_add(member.volume)
            .map_err(|_| DataError::Protocol {
                message: "4h volume sum overflowed".to_owned(),
            })?;
    }
    let high = members
        .iter()
        .map(|bar| bar.high)
        .max()
        .ok_or_else(|| DataError::Protocol {
            message: "4h bucket has no high".to_owned(),
        })?;
    let low = members
        .iter()
        .map(|bar| bar.low)
        .min()
        .ok_or_else(|| DataError::Protocol {
            message: "4h bucket has no low".to_owned(),
        })?;

    Ok(Some(Bar {
        symbol: first.symbol.clone(),
        venue: ProviderId::YahooFinance,
        timeframe: Timeframe::H4,
        open_time: bucket_open,
        open: first.open,
        high,
        low,
        close: last.close,
        volume,
        trades: None,
        received_at: members
            .iter()
            .map(|bar| bar.received_at)
            .max()
            .unwrap_or(first.received_at),
    }))
}

/// Drops bars that open outside the instrument's session.
fn session_filter(bars: &mut Vec<Bar>, session: YahooSession) {
    bars.retain(|bar| session.window(bar.open_time).is_some());
}

/// Parses `chart.result[0]` into 1h bars, skipping null rows and forming bars.
fn parse_chart(
    result: &ChartResult,
    instrument: &YahooInstrument,
    timeframe: Timeframe,
    now: Timestamp,
) -> Result<Vec<Bar>, DataError> {
    let meta_symbol = result
        .meta
        .symbol
        .as_deref()
        .ok_or_else(|| DataError::Protocol {
            message: "chart meta.symbol is missing".to_owned(),
        })?;
    if !instrument.accepts_meta_symbol(meta_symbol) {
        return Err(DataError::Protocol {
            message: format!(
                "chart meta.symbol {meta_symbol:?} does not match mapped symbol {:?}",
                instrument.yahoo
            ),
        });
    }

    let quote = result
        .indicators
        .quote
        .first()
        .ok_or_else(|| DataError::Protocol {
            message: "chart indicators.quote[0] is missing".to_owned(),
        })?;
    let timestamps: &[Option<i64>] = result.timestamp.as_deref().unwrap_or(&[]);
    if timestamps.is_empty() {
        return Ok(Vec::new());
    }
    for (name, len) in [
        ("open", quote.open.len()),
        ("high", quote.high.len()),
        ("low", quote.low.len()),
        ("close", quote.close.len()),
        ("volume", quote.volume.len()),
    ] {
        if len != timestamps.len() {
            return Err(DataError::Protocol {
                message: format!(
                    "chart indicators.quote[0].{name} has {len} entries for {} timestamps",
                    timestamps.len()
                ),
            });
        }
    }

    let mut bars = Vec::with_capacity(timestamps.len());
    for (index, stamp) in timestamps.iter().enumerate() {
        let Some(seconds) = stamp else {
            continue;
        };
        let (Some(open), Some(high), Some(low), Some(close), Some(volume)) = (
            quote.open.get(index).and_then(Option::as_ref),
            quote.high.get(index).and_then(Option::as_ref),
            quote.low.get(index).and_then(Option::as_ref),
            quote.close.get(index).and_then(Option::as_ref),
            quote.volume.get(index).and_then(Option::as_ref),
        ) else {
            continue;
        };
        if [open, high, low, close, volume]
            .iter()
            .any(|number| number.as_f64().is_some_and(|value| !value.is_finite()))
        {
            continue;
        }

        let open_time =
            Timestamp::from_millisecond(seconds.checked_mul(1_000).ok_or_else(|| {
                DataError::Protocol {
                    message: format!("chart row {index} timestamp overflows milliseconds"),
                }
            })?)
            .map_err(|_| DataError::Protocol {
                message: format!("chart row {index} timestamp is not representable"),
            })?;
        let bar = Bar {
            symbol: instrument.symbol.to_owned(),
            venue: ProviderId::YahooFinance,
            timeframe,
            open_time,
            open: parse_price(open, index, "open")?,
            high: parse_price(high, index, "high")?,
            low: parse_price(low, index, "low")?,
            close: parse_price(close, index, "close")?,
            volume: parse_qty(volume, index)?,
            trades: None,
            received_at: now,
        };
        if bar.is_closed(now) {
            bars.push(bar);
        }
    }
    bars.sort_by_key(|bar| bar.open_time);
    Ok(bars)
}

/// Converts a JSON number through its shortest round-trip text to a [`Price`].
fn parse_price(value: &Number, row: usize, field: &str) -> Result<Price, DataError> {
    let text = value.to_string();
    Price::try_from(text.as_str()).map_err(|_| DataError::Protocol {
        message: format!("chart row {row} {field} is not a representable price"),
    })
}

/// Converts a JSON number through its shortest round-trip text to a [`Qty`].
fn parse_qty(value: &Number, row: usize) -> Result<Qty, DataError> {
    let text = value.to_string();
    Qty::try_from(text.as_str()).map_err(|_| DataError::Protocol {
        message: format!("chart row {row} volume is not a representable quantity"),
    })
}

/// The Yahoo interval for a [`Timeframe`], or `None` when unsupported.
///
/// Yahoo has no 4h interval; [`Timeframe::H4`] requests 1h bars and aggregates
/// them. `Timeframe` is `#[non_exhaustive]`, so a future variant fails closed.
const fn yahoo_interval(timeframe: Timeframe) -> Option<&'static str> {
    match timeframe {
        Timeframe::M1 => Some("1m"),
        Timeframe::M5 => Some("5m"),
        Timeframe::M15 => Some("15m"),
        Timeframe::H1 | Timeframe::H4 => Some("1h"),
        Timeframe::D1 => Some("1d"),
        _ => None,
    }
}

/// The granularity of the rows a request actually returns.
const fn source_timeframe(requested: Timeframe) -> Timeframe {
    match requested {
        Timeframe::H4 => Timeframe::H1,
        other => other,
    }
}

/// The venue's lookback limit for an interval, when it has one.
fn lookback_seconds(interval: &str) -> Option<i64> {
    match interval {
        "1m" => Some(M1_LOOKBACK_SECONDS),
        "5m" | "15m" => Some(INTRADAY_LOOKBACK_SECONDS),
        "1h" => Some(H1_LOOKBACK_SECONDS),
        _ => None,
    }
}

/// The chart query, either a named range or an explicit half-open period.
#[derive(Debug, Clone, Copy)]
struct ChartQuery {
    interval: &'static str,
    span: Span,
}

/// How the request selects its window on the venue.
#[derive(Debug, Clone, Copy)]
enum Span {
    /// Explicit Unix-second bounds, `[period1, period2)`.
    Periods { period1: i64, period2: i64 },
    /// A named Yahoo range such as `5d`.
    Range(YahooRange),
}

impl ChartQuery {
    /// An explicit `[period1, period2)` request in Unix seconds.
    const fn periods(interval: &'static str, period1: i64, period2: i64) -> Self {
        Self {
            interval,
            span: Span::Periods { period1, period2 },
        }
    }

    /// A named-range request.
    const fn range(interval: &'static str, range: YahooRange) -> Self {
        Self {
            interval,
            span: Span::Range(range),
        }
    }

    /// The exact query pairs sent to the venue.
    fn params(&self) -> Vec<(&'static str, String)> {
        let mut params = vec![("interval", self.interval.to_owned())];
        match self.span {
            Span::Periods { period1, period2 } => {
                params.push(("period1", period1.to_string()));
                params.push(("period2", period2.to_string()));
            }
            Span::Range(range) => params.push(("range", range.as_str().to_owned())),
        }
        params.push(("includePrePost", "false".to_owned()));
        params.push(("events", "div,split".to_owned()));
        params
    }
}

/// Builds the shared client: 5 s connect and 10 s request timeouts, neutral
/// user agent, no auth.
///
/// # Errors
///
/// Returns [`DataError::Venue`] when the builder fails (typically TLS backend
/// initialization). The message omits the builder detail so environment-derived
/// text such as a proxy URL can never leak.
fn build_client() -> Result<Client, DataError> {
    Client::builder()
        .connect_timeout(YAHOO_CONNECT_TIMEOUT)
        .timeout(YAHOO_REQUEST_TIMEOUT)
        .user_agent(YAHOO_USER_AGENT)
        .build()
        .map_err(|_| DataError::Venue {
            venue: ProviderId::YahooFinance,
            message: "HTTP client construction failed".to_owned(),
        })
}

/// Emits the unofficial-source warning once per process.
fn warn_once() {
    if !WARNED.swap(true, Ordering::Relaxed) {
        warn!("{YAHOO_DISCLAIMER}");
    }
}

/// Maps a transport failure to a venue error without a URL or header.
fn transport_error(error: &reqwest::Error) -> DataError {
    let kind = if error.is_timeout() {
        "request timed out"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_body() {
        "request body failed"
    } else if error.is_decode() {
        "response decode failed"
    } else {
        "transport failed"
    };
    DataError::Venue {
        venue: ProviderId::YahooFinance,
        message: format!("chart {kind}"),
    }
}

/// The error for an adapter that has tripped its throttle circuit breaker.
fn disabled_error() -> DataError {
    DataError::Venue {
        venue: ProviderId::YahooFinance,
        message: "chart disabled for this session after repeated rate limiting (HTTP 429/999)"
            .to_owned(),
    }
}

/// The error for a throttle response that was not retried.
fn throttle_error(status: u16, disabled: bool) -> DataError {
    if disabled {
        return disabled_error();
    }
    DataError::Venue {
        venue: ProviderId::YahooFinance,
        message: format!("HTTP {status} rate limited by the chart endpoint"),
    }
}

/// Reads a delta-seconds `Retry-After` header; HTTP-date values are ignored.
fn retry_after(response: &Response) -> Option<Duration> {
    parse_retry_after(
        response
            .headers()
            .get(reqwest::header::RETRY_AFTER)?
            .to_str()
            .ok()?,
    )
}

/// Parses a delta-seconds `Retry-After` value; HTTP dates are not supported.
fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

/// Builds a sanitized venue message from an HTTP error response.
fn http_error_message(status: u16, body: &str) -> String {
    if let Ok(envelope) = serde_json::from_str::<ChartEnvelope>(body)
        && let Some(error) = envelope.chart.error
    {
        let detail = describe_chart_error(&error);
        if !detail.is_empty() {
            return format!("HTTP {status} from chart: {detail}");
        }
    }
    format!("HTTP {status} from chart: {}", sanitize_snippet(body))
}

/// Joins a Yahoo `chart.error` code and description into one bounded string.
fn describe_chart_error(error: &ChartError) -> String {
    let mut parts = Vec::new();
    for value in [&error.code, &error.description].into_iter().flatten() {
        let value = sanitize_snippet(value);
        if !value.is_empty() {
            parts.push(value);
        }
    }
    parts.join(": ")
}

/// Strips control characters and caps a venue snippet.
fn sanitize_snippet(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(MAX_ERROR_SNIPPET_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Returns `chart.result` exactly one, after checking `chart.error`.
fn unwrap_chart(envelope: ChartEnvelope) -> Result<ChartResult, DataError> {
    if let Some(error) = envelope.chart.error {
        let detail = describe_chart_error(&error);
        if !detail.is_empty() {
            return Err(DataError::Venue {
                venue: ProviderId::YahooFinance,
                message: format!("chart: {detail}"),
            });
        }
    }
    let mut results = envelope.chart.result.unwrap_or_default();
    match results.len() {
        1 => results.pop().ok_or_else(|| DataError::Protocol {
            message: "chart result disappeared".to_owned(),
        }),
        0 => Err(DataError::Venue {
            venue: ProviderId::YahooFinance,
            message: "chart returned no result".to_owned(),
        }),
        count => Err(DataError::Protocol {
            message: format!("chart returned {count} results for one symbol"),
        }),
    }
}

/// Adds whole hours to an instant, rejecting overflow.
fn add_hours(instant: Timestamp, hours: i64) -> Option<Timestamp> {
    instant.checked_add(SignedDuration::from_hours(hours)).ok()
}

/// `chart` response envelope.
#[derive(Debug, Deserialize)]
struct ChartEnvelope {
    chart: ChartBody,
}

/// The `chart` object: either one result or an error.
#[derive(Debug, Deserialize)]
struct ChartBody {
    result: Option<Vec<ChartResult>>,
    error: Option<ChartError>,
}

/// A Yahoo `chart.error` payload.
#[derive(Debug, Deserialize)]
struct ChartError {
    code: Option<String>,
    description: Option<String>,
}

/// One `chart.result[0]` entry.
#[derive(Debug, Deserialize)]
struct ChartResult {
    meta: ChartMeta,
    timestamp: Option<Vec<Option<i64>>>,
    indicators: ChartIndicators,
}

/// The `meta` object; only the echoed symbol is consulted.
#[derive(Debug, Deserialize)]
struct ChartMeta {
    symbol: Option<String>,
}

/// The `indicators` object.
#[derive(Debug, Deserialize)]
struct ChartIndicators {
    quote: Vec<ChartQuote>,
}

/// Parallel OHLCV arrays. Values are `null` for a row the venue did not print.
#[derive(Debug, Deserialize)]
struct ChartQuote {
    #[serde(default)]
    open: Vec<Option<Number>>,
    #[serde(default)]
    high: Vec<Option<Number>>,
    #[serde(default)]
    low: Vec<Option<Number>>,
    #[serde(default)]
    close: Vec<Option<Number>>,
    #[serde(default)]
    volume: Vec<Option<Number>>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn retry_after_reads_only_delta_seconds() {
        assert_eq!(parse_retry_after("2"), Some(Duration::from_secs(2)));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert_eq!(parse_retry_after("-1"), None);
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let chart = YahooChart::with_base_url("http://127.0.0.1:1").expect("client builds");
        assert_eq!(chart.backoff(0), Duration::from_secs(1));
        assert_eq!(chart.backoff(1), Duration::from_secs(2));
        assert_eq!(chart.backoff(5), Duration::from_secs(30));
    }

    #[test]
    fn bucket_bounds_anchor_at_session_open() {
        let open = Timestamp::from_millisecond(0).unwrap();
        let close = Timestamp::from_millisecond(390 * 60_000).unwrap();
        let bar = Timestamp::from_millisecond(150 * 60_000).unwrap();
        let (bucket_open, bucket_end) = bucket_bounds(open, close, bar).unwrap();
        assert_eq!(bucket_open, open);
        assert_eq!(
            bucket_end,
            Timestamp::from_millisecond(240 * 60_000).unwrap()
        );
    }
}

/// Fuzz-only entrypoint for the Yahoo Finance chart JSON decoder.
///
/// Compiled only with the off-by-default `fuzz-parsers` feature (which also
/// enables `unofficial-sources`). A raw chart body is decoded through the same
/// envelope unwrap and [`parse_chart`] path as the live `normalize` step,
/// resolving the instrument from the echoed `meta.symbol` and using a fixed
/// clock far enough in the future that fixture bars are closed.
#[cfg(feature = "fuzz-parsers")]
pub(crate) mod fuzz {
    use ap_core::enums::Timeframe;
    use jiff::Timestamp;

    use super::{ChartEnvelope, YAHOO_INSTRUMENTS, parse_chart, session_filter, unwrap_chart};
    use crate::source::DataError;

    /// Deterministic "now" in Unix milliseconds (2033-05-18), after all
    /// recorded fixture stamps.
    const FIXED_NOW_MS: i64 = 2_000_000_000_000;

    /// Parses a Yahoo chart response body into session-filtered 1h bars.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Protocol`] on invalid JSON, a malformed chart
    /// result, a missing or unmapped `meta.symbol`, or a bad/HLC row, and
    /// [`DataError::Venue`] when the chart carries an API error.
    pub fn parse_chart_body(body: &str) -> Result<(), DataError> {
        let envelope: ChartEnvelope =
            serde_json::from_str(body).map_err(|error| DataError::Protocol {
                message: format!("chart payload: {error}"),
            })?;
        let result = unwrap_chart(envelope)?;
        let meta_symbol = result
            .meta
            .symbol
            .as_deref()
            .ok_or_else(|| DataError::Protocol {
                message: "chart meta.symbol is missing".to_owned(),
            })?;
        let Some(instrument) = YAHOO_INSTRUMENTS
            .iter()
            .find(|instrument| instrument.accepts_meta_symbol(meta_symbol))
        else {
            return Err(DataError::Protocol {
                message: format!(
                    "chart meta.symbol {meta_symbol:?} is not in the Yahoo symbol map"
                ),
            });
        };
        let now =
            Timestamp::from_millisecond(FIXED_NOW_MS).map_err(|error| DataError::Protocol {
                message: format!("fuzz fixed clock: {error}"),
            })?;
        let mut bars = parse_chart(&result, instrument, Timeframe::H1, now)?;
        session_filter(&mut bars, instrument.session);
        Ok(())
    }
}
