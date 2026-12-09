//! FX reference rates for reporting-currency conversion.
//!
//! **Reporting only.** These are daily reference rates, not quotes. They must
//! never drive a fill, a position size, a fee, or a risk check. There is no
//! bid/ask, no intraday cadence, and no execution surface here: the only
//! consumer is reporting (equity, `PnL`, and UI amounts converted into the
//! configured `reporting_currency`).
//!
//! # Provider order
//!
//! 1. **Frankfurter v2** (`GET /v2/rates?base=USD&quotes=EUR,GBP,GHS`). The
//!    response is one row per pair, each with its own `date`, because the
//!    underlying central banks publish on different schedules. Every requested
//!    quote must be present: a partial map fails the whole attempt instead of
//!    being returned (v1 silently dropped unknown symbols, and that trap must
//!    not survive the port).
//! 2. **open.er-api v6** (`GET /v6/latest/USD`) when Frankfurter fails with a
//!    network error, `5xx`, `429`, a malformed payload, or a missing requested
//!    quote. The response must report `result == "success"`; its
//!    `time_last_update_unix` becomes the `as_of` date for every parsed pair,
//!    because that provider publishes a single daily timestamp.
//! 3. **Last-known-good, in memory.** [`FxClient::snapshot`] remembers the last
//!    live snapshot and, when both providers fail, returns that snapshot with
//!    [`FxStatus::Stale`] and its original `fetched_at` and per-pair `as_of`
//!    dates. Nothing is synthesized, and the cache never touches disk.
//!
//! A snapshot is built from exactly one provider. Providers and their dates are
//! never merged: a merged map cannot be audited, and cross-rate arithmetic
//! across snapshots mixes dates. Cross-rates (for example `EUR` to `GBP`) are
//! computed only within one snapshot.
//!
//! # Attribution and redistribution
//!
//! Frankfurter asks for no attribution (it is appreciated) and permits
//! commercial use of its blended rates.
//!
//! open.er-api requires the attribution **"Rates By Exchange Rate API"** with a
//! link to <https://www.exchangerate-api.com>, allows caching, and **does not
//! allow redistribution**. [`FxProvider::attribution`] returns the required
//! text so a UI or report can display it next to any rate that came from the
//! fallback. This module stores no rate outside process memory and never
//! implies a redistribution right.
//!
//! [`DataError`]: crate::DataError

// The architecture names this module `fx` and the brief pins the public type
// names (`FxRate`, `FxSnapshot`, ...), so the `Fx` prefix intentionally repeats
// the module name.
#![allow(clippy::module_name_repetitions)]

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ap_core::enums::ProviderId;
use ap_core::{Clock, Currency, Money, WallClock};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use reqwest::{Client, Response, StatusCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Number;

use crate::source::DataError;

/// Production Frankfurter base URL; the adapter appends [`FRANKFURTER_RATES_PATH`].
pub const FRANKFURTER_BASE_URL: &str = "https://api.frankfurter.dev";

/// Production open.er-api base URL; the adapter appends [`OPEN_ER_API_LATEST_PATH`].
pub const OPEN_ER_API_BASE_URL: &str = "https://open.er-api.com";

/// Frankfurter v2 rates path. v2 uses `base`/`quotes`; the v1 `symbols`
/// parameter is deprecated and silently drops currencies such as `GHS`.
pub const FRANKFURTER_RATES_PATH: &str = "/v2/rates";

/// open.er-api open-access path for a USD base. No key and no header.
pub const OPEN_ER_API_LATEST_PATH: &str = "/v6/latest/USD";

/// Base currency of every snapshot this client produces.
pub const REPORTING_BASE: Currency = Currency::Usd;

/// Quotes requested from every provider, including the Ghanaian cedi (`GHS`).
pub const REPORTING_QUOTES: [Currency; 3] = [Currency::Eur, Currency::Gbp, Currency::Ghs];

/// Per-request timeout. Every external call needs one (rust-engineering §4).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// TCP/TLS connect timeout, shorter than the whole-request budget.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Neutral user agent; the adapter identifies itself and no one else.
const USER_AGENT: &str = "algopal/0.1";

/// Cap on how much of a failed response body is read, in bytes.
const MAX_ERROR_BODY_BYTES: usize = 1024;

/// Cap on the sanitized error snippet, in characters.
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// The provider that produced a snapshot.
///
/// Exactly one provider backs a [`FxSnapshot`]; provenance is never relabeled
/// and never merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum FxProvider {
    /// Frankfurter v2, the primary provider.
    Frankfurter,
    /// open.er-api v6, used only when Frankfurter fails.
    OpenErApi,
}

impl FxProvider {
    /// The wire name, as used in serde, logs, and reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Frankfurter => "FRANKFURTER",
            Self::OpenErApi => "OPEN_ER_API",
        }
    }

    /// Attribution text required by this provider, if any.
    ///
    /// open.er-api requires "Rates By Exchange Rate API" with a link to
    /// <https://www.exchangerate-api.com>; its terms do not allow
    /// redistribution. Frankfurter requires no attribution.
    #[must_use]
    pub const fn attribution(self) -> &'static str {
        match self {
            Self::Frankfurter => "Rates by Frankfurter (frankfurter.dev); attribution appreciated",
            Self::OpenErApi => {
                "Rates By Exchange Rate API (https://www.exchangerate-api.com); not for redistribution"
            }
        }
    }
}

impl fmt::Display for FxProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frankfurter => f.write_str("Frankfurter"),
            Self::OpenErApi => f.write_str("open.er-api"),
        }
    }
}

/// Freshness of a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum FxStatus {
    /// The snapshot was fetched from a provider during this call.
    Live,
    /// Both providers failed and this is the last-known-good snapshot,
    /// returned with its original dates. [`FxSnapshot::age`] carries the delay.
    Stale,
}

impl FxStatus {
    /// The wire name, as used in serde, logs, and reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "LIVE",
            Self::Stale => "STALE",
        }
    }
}

impl fmt::Display for FxStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One reference rate for `base` -> `quote`.
///
/// `as_of` is the provider's own date for this pair. It is intentionally not
/// lifted to the snapshot: in one Frankfurter response `EUR` and `GBP` can be
/// dated today while `GHS` is dated two days earlier, because the Bank of Ghana
/// does not publish daily. A single snapshot-level date would be wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxRate {
    /// Base currency of the pair.
    pub base: Currency,
    /// Quote currency of the pair.
    pub quote: Currency,
    /// How many units of `quote` one unit of `base` buys. Always positive.
    pub rate: Decimal,
    /// The provider's publication date for this pair.
    pub as_of: Date,
    /// Provider that published the rate.
    pub provider: FxProvider,
}

/// An immutable set of reporting rates from one provider.
///
/// `rates` contains only non-base quotes. Converting a base amount to the base
/// currency is the identity and is handled by [`FxSnapshot::convert`], so no
/// synthetic `1.0` row is ever stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxSnapshot {
    /// Base currency every rate is quoted from.
    pub base: Currency,
    /// Rates keyed by quote currency.
    pub rates: BTreeMap<Currency, FxRate>,
    /// Local fetch instant, in Unix milliseconds. Preserved verbatim when the
    /// snapshot is later served as [`FxStatus::Stale`].
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub fetched_at: Timestamp,
    /// Provider that produced this snapshot; never mixed with another.
    pub provider: FxProvider,
    /// Whether this snapshot came from a provider during the current call or
    /// from the in-memory last-known-good copy.
    pub status: FxStatus,
}

impl FxSnapshot {
    /// Returns the rate for `quote`, or `None` when the snapshot does not carry
    /// it. A missing rate is never substituted with `1` or a stale other-pair
    /// value.
    #[must_use]
    pub fn rate(&self, quote: Currency) -> Option<&FxRate> {
        self.rates.get(&quote)
    }

    /// The most recent per-pair `as_of` date, for display only.
    ///
    /// This is **not** a single date for every pair: each [`FxRate`] keeps its
    /// own date, and conversion or reporting must use that one. `None` when the
    /// snapshot is empty.
    #[must_use]
    pub fn as_of(&self) -> Option<Date> {
        self.rates.values().map(|rate| rate.as_of).max()
    }

    /// How old the snapshot is at `now`.
    ///
    /// Negative when `now` precedes `fetched_at` (clock skew); callers should
    /// treat that as "unknown age" rather than as freshness.
    #[must_use]
    pub fn age(&self, now: Timestamp) -> SignedDuration {
        now.duration_since(self.fetched_at)
    }

    /// Converts `amount` into `target` using this snapshot.
    ///
    /// Same-currency conversion is the identity and needs no rate. Otherwise the
    /// amount must be denominated in [`FxSnapshot::base`] and the snapshot must
    /// carry a rate for `target`.
    ///
    /// This is reporting conversion only; the result must never be used for
    /// order sizing, fills, fees, or risk limits.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] naming `currency` when the amount's
    /// currency is neither `target` nor [`FxSnapshot::base`], naming `rate` when
    /// the snapshot lacks the target rate, and naming the conversion result when
    /// it overflows the decimal range or exceeds the money scale limit.
    pub fn convert(&self, amount: Money, target: Currency) -> Result<Money, DataError> {
        if amount.currency() == target {
            return Ok(amount);
        }
        if amount.currency() != self.base {
            return Err(DataError::InvalidRequest {
                field: "currency",
                reason: format!(
                    "amount is {} but the snapshot base is {}",
                    amount.currency(),
                    self.base
                ),
            });
        }
        let rate = self
            .rates
            .get(&target)
            .ok_or_else(|| DataError::InvalidRequest {
                field: "rate",
                reason: format!("snapshot has no {} rate", target.as_str()),
            })?;
        if rate.base != self.base || rate.quote != target {
            return Err(DataError::Protocol {
                message: format!(
                    "FX snapshot rate is {}->{} but was looked up as {}->{}",
                    rate.base, rate.quote, self.base, target
                ),
            });
        }
        if rate.rate <= Decimal::ZERO {
            return Err(DataError::Protocol {
                message: format!("FX snapshot rate {}->{} is not positive", rate.base, target),
            });
        }

        let converted =
            amount
                .amount()
                .checked_mul(rate.rate)
                .ok_or_else(|| DataError::InvalidRequest {
                    field: "amount",
                    reason: "conversion overflows the decimal range".to_owned(),
                })?;
        Money::new(converted, target).map_err(|error| DataError::InvalidRequest {
            field: "amount",
            reason: format!("conversion result is not representable: {error}"),
        })
    }
}

/// Converts `amount` into `target` with `snapshot`.
///
/// Free-function form of [`FxSnapshot::convert`], kept for call sites that
/// prefer an explicit snapshot argument.
///
/// # Errors
///
/// Returns the same errors as [`FxSnapshot::convert`].
pub fn convert(amount: Money, target: Currency, snapshot: &FxSnapshot) -> Result<Money, DataError> {
    snapshot.convert(amount, target)
}

/// In-memory last-known-good snapshots.
///
/// The cache stores only [`FxStatus::Live`] snapshots; a stale copy can never
/// replace a live one. Every read clones, so a caller cannot mutate the stored
/// snapshot. Nothing is persisted to disk in Phase 2.
#[derive(Debug, Default)]
pub struct FxCache {
    last_known_good: Mutex<Option<FxSnapshot>>,
}

impl FxCache {
    /// Creates an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores `snapshot` when it is live. Stale snapshots are ignored so ages
    /// and original dates are never overwritten by a fallback copy.
    pub fn store(&self, snapshot: &FxSnapshot) {
        if snapshot.status == FxStatus::Live {
            *self.lock() = Some(snapshot.clone());
        }
    }

    /// Returns the stored snapshot exactly as fetched, or `None`.
    #[must_use]
    pub fn get(&self) -> Option<FxSnapshot> {
        self.lock().clone()
    }

    /// The stored last-known-good snapshot exactly as fetched, or `None`.
    ///
    /// This is the live copy; [`FxCache::stale`] returns the same snapshot
    /// labeled [`FxStatus::Stale`].
    #[must_use]
    pub fn last_known_good(&self) -> Option<FxSnapshot> {
        self.get()
    }

    /// Returns the stored snapshot labeled [`FxStatus::Stale`], or `None`.
    ///
    /// `fetched_at` and every per-pair `as_of` date are preserved unchanged.
    #[must_use]
    pub fn stale(&self) -> Option<FxSnapshot> {
        self.get().map(|mut snapshot| {
            snapshot.status = FxStatus::Stale;
            snapshot
        })
    }

    /// Drops the stored snapshot.
    pub fn clear(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> MutexGuard<'_, Option<FxSnapshot>> {
        self.last_known_good
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// FX reference-rate client with the pinned provider order.
///
/// The client is stateless apart from its [`FxCache`]; it owns one [`Client`]
/// with a 10 s timeout and the neutral `algopal/0.1` user agent, and attaches no
/// authentication header (both providers are public and keyless).
///
/// [`FxClient::fetch`] performs one live attempt and never returns a stale
/// snapshot. [`FxClient::snapshot`] is the cache-aware entry point: on failure
/// it returns the last live snapshot marked [`FxStatus::Stale`].
///
/// Rates are for reporting only and must never drive a fill or a risk check.
#[derive(Debug)]
pub struct FxClient {
    frankfurter_base: String,
    open_er_base: String,
    client: Client,
    clock: Arc<dyn Clock>,
    cache: FxCache,
}

impl FxClient {
    /// Creates a client for the production providers.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed
    /// (for example a broken TLS backend).
    pub fn new() -> Result<Self, DataError> {
        Self::with_base_urls(FRANKFURTER_BASE_URL, OPEN_ER_API_BASE_URL)
    }

    /// Creates a client pointed at `frankfurter` and `open_er`, used by tests
    /// and by future configuration. A trailing `/` is trimmed.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when the HTTP client cannot be constructed.
    pub fn with_base_urls(
        frankfurter: impl Into<String>,
        open_er: impl Into<String>,
    ) -> Result<Self, DataError> {
        Ok(Self {
            frankfurter_base: frankfurter.into().trim_end_matches('/').to_owned(),
            open_er_base: open_er.into().trim_end_matches('/').to_owned(),
            client: build_client()?,
            clock: Arc::new(WallClock),
            cache: FxCache::new(),
        })
    }

    /// Replaces the clock; the seam tests use to pin `fetched_at` and age.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The base currency of every snapshot this client produces.
    #[must_use]
    pub const fn base(&self) -> Currency {
        REPORTING_BASE
    }

    /// The quotes every snapshot requests, including `GHS`.
    #[must_use]
    pub const fn quotes(&self) -> &'static [Currency] {
        &REPORTING_QUOTES
    }

    /// The in-memory last-known-good cache.
    #[must_use]
    pub const fn cache(&self) -> &FxCache {
        &self.cache
    }

    /// The in-memory last-known-good snapshot, if a live fetch has succeeded.
    ///
    /// The returned copy keeps its [`FxStatus::Live`] label and original
    /// `fetched_at`; use [`FxClient::snapshot`] to obtain a stale-labelled copy
    /// when both providers are down.
    #[must_use]
    pub fn last_known_good(&self) -> Option<FxSnapshot> {
        self.cache.last_known_good()
    }

    /// Fetches one live snapshot, trying Frankfurter first and open.er-api only
    /// when the primary failure is recoverable.
    ///
    /// The result is never stale and never merges providers. A `4xx` other than
    /// `429` means the request itself is wrong, so it fails without trying the
    /// fallback; network errors, `5xx`, `429`, malformed payloads, and missing
    /// requested quotes do fall back.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::Venue`] when both providers fail. The message names
    /// both attempts and carries only bounded, sanitized body snippets; it
    /// never contains a URL, header, or secret.
    pub async fn fetch(&self) -> Result<FxSnapshot, DataError> {
        let fetched_at = self.clock.now();
        match self.fetch_frankfurter(fetched_at).await {
            Ok(snapshot) => Ok(snapshot),
            Err(AttemptFailure::Fatal(error)) => Err(error),
            Err(AttemptFailure::Recoverable(primary)) => {
                match self.fetch_open_er_api(fetched_at).await {
                    Ok(snapshot) => Ok(snapshot),
                    Err(fallback) => Err(combined_failure(&primary, &fallback.into_error())),
                }
            }
        }
    }

    /// Returns a live snapshot when a provider succeeds, otherwise the
    /// last-known-good snapshot marked [`FxStatus::Stale`].
    ///
    /// A successful fetch replaces the cache. A stale result keeps its original
    /// `fetched_at` and per-pair `as_of` dates; use [`FxSnapshot::age`] to show
    /// how old it is. Refreshing more than every 12 hours is unnecessary:
    /// reference rates change at most a few times per working day.
    ///
    /// # Errors
    ///
    /// Returns the [`FxClient::fetch`] error when both providers fail and the
    /// cache is empty. A stale snapshot is returned as `Ok`, because its status
    /// and age tell the caller exactly what it is.
    pub async fn snapshot(&self) -> Result<FxSnapshot, DataError> {
        match self.fetch().await {
            Ok(snapshot) => {
                self.cache.store(&snapshot);
                Ok(snapshot)
            }
            Err(error) => self.cache.stale().ok_or(error),
        }
    }

    /// One Frankfurter v2 attempt.
    async fn fetch_frankfurter(&self, fetched_at: Timestamp) -> Result<FxSnapshot, AttemptFailure> {
        let url = format!("{}{FRANKFURTER_RATES_PATH}", self.frankfurter_base);
        let quotes = REPORTING_QUOTES
            .iter()
            .map(|quote| quote.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let response = self
            .client
            .get(url)
            .query(&[
                ("base", REPORTING_BASE.as_str()),
                ("quotes", quotes.as_str()),
            ])
            .send()
            .await
            .map_err(|error| {
                AttemptFailure::Recoverable(transport_error(FxProvider::Frankfurter, &error))
            })?;

        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response).await;
            let error = http_error(FxProvider::Frankfurter, status, &body);
            return Err(if is_recoverable(status) {
                AttemptFailure::Recoverable(error)
            } else {
                AttemptFailure::Fatal(error)
            });
        }

        let body = response.text().await.map_err(|_| {
            AttemptFailure::Recoverable(venue_error(
                ProviderId::EcbFrankfurter,
                "Frankfurter v2 /rates response body could not be read",
            ))
        })?;
        let rows: Vec<WireFrankfurterRate> = serde_json::from_str(&body).map_err(|error| {
            AttemptFailure::Recoverable(DataError::Protocol {
                message: format!("Frankfurter v2 /rates payload: {error}"),
            })
        })?;

        parse_frankfurter(rows, fetched_at).map_err(AttemptFailure::Recoverable)
    }

    /// One open.er-api v6 attempt.
    async fn fetch_open_er_api(&self, fetched_at: Timestamp) -> Result<FxSnapshot, AttemptFailure> {
        let url = format!("{}{OPEN_ER_API_LATEST_PATH}", self.open_er_base);
        let response = self.client.get(url).send().await.map_err(|error| {
            AttemptFailure::Recoverable(transport_error(FxProvider::OpenErApi, &error))
        })?;

        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response).await;
            let error = http_error(FxProvider::OpenErApi, status, &body);
            return Err(if is_recoverable(status) {
                AttemptFailure::Recoverable(error)
            } else {
                AttemptFailure::Fatal(error)
            });
        }

        let body = response.text().await.map_err(|_| {
            AttemptFailure::Recoverable(venue_error(
                ProviderId::OpenErApi,
                "open.er-api v6 response body could not be read",
            ))
        })?;
        let wire: WireOpenErApi = serde_json::from_str(&body).map_err(|error| {
            AttemptFailure::Recoverable(DataError::Protocol {
                message: format!("open.er-api v6 payload: {error}"),
            })
        })?;

        parse_open_er_api(&wire, fetched_at).map_err(AttemptFailure::Recoverable)
    }
}

/// Why one provider attempt failed, and whether the pinned order allows the
/// next provider to run.
#[derive(Debug)]
enum AttemptFailure {
    /// Network error, `5xx`, `429`, malformed payload, or a missing quote: the
    /// fallback is allowed.
    Recoverable(DataError),
    /// A `4xx` other than `429`: the request is wrong, so retrying another
    /// provider would hide a bug. No fallback.
    Fatal(DataError),
}

impl AttemptFailure {
    fn into_error(self) -> DataError {
        match self {
            Self::Recoverable(error) | Self::Fatal(error) => error,
        }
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
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|_| DataError::Venue {
            venue: ProviderId::EcbFrankfurter,
            message: "HTTP client construction failed".to_owned(),
        })
}

/// `429` and `5xx` are retryable on the fallback; other `4xx` are not.
fn is_recoverable(status: StatusCode) -> bool {
    status.as_u16() == 429 || status.is_server_error()
}

/// Maps a transport failure to a venue error without a URL, headers, or body.
fn transport_error(provider: FxProvider, error: &reqwest::Error) -> DataError {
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
    venue_error(provider_id(provider), format!("{provider} request: {kind}"))
}

/// Maps an FX provider to its exact [`ProviderId`].
fn provider_id(provider: FxProvider) -> ProviderId {
    match provider {
        FxProvider::Frankfurter => ProviderId::EcbFrankfurter,
        FxProvider::OpenErApi => ProviderId::OpenErApi,
    }
}

/// Builds the FX family venue error with exact provider provenance.
fn venue_error(provider: ProviderId, message: impl Into<String>) -> DataError {
    DataError::Venue {
        venue: provider,
        message: message.into(),
    }
}

/// Builds an HTTP-status error with a bounded, sanitized body snippet.
fn http_error(provider: FxProvider, status: StatusCode, body: &str) -> DataError {
    venue_error(
        provider_id(provider),
        format!(
            "HTTP {} from {provider}: {}",
            status.as_u16(),
            sanitize_snippet(body)
        ),
    )
}

/// Combines both provider failures into one typed error.
fn combined_failure(primary: &DataError, fallback: &DataError) -> DataError {
    venue_error(
        ProviderId::FxReference,
        format!(
            "no FX reference-rate provider succeeded: Frankfurter: {}; open.er-api: {}",
            error_detail(primary),
            error_detail(fallback)
        ),
    )
}

/// Extracts the sanitized detail from an error for the combined message.
fn error_detail(error: &DataError) -> String {
    match error {
        DataError::Venue { message, .. } | DataError::Protocol { message } => message.clone(),
        DataError::InvalidRequest { field, reason } => format!("{field}: {reason}"),
        other => other.to_string(),
    }
}

/// Reads at most [`MAX_ERROR_BODY_BYTES`] of a failed response body.
async fn read_error_body(mut response: Response) -> String {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// Collapses a body into a single bounded, control-free line.
fn sanitize_snippet(raw: &str) -> String {
    let mut characters = raw.chars();
    let head: String = characters
        .by_ref()
        .take(MAX_ERROR_SNIPPET_CHARS)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let collapsed = head.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "<empty body>".to_owned();
    }
    if characters.next().is_some() {
        return format!("{collapsed}…");
    }
    collapsed
}

/// One Frankfurter v2 `/rates` row: one pair, one date.
#[derive(Debug, Deserialize)]
struct WireFrankfurterRate {
    date: String,
    base: String,
    quote: String,
    /// JSON number, parsed from its shortest decimal form so no `f64` touches a
    /// rate.
    rate: Number,
}

/// open.er-api v6 `/latest/USD` payload; only the fields the adapter uses.
#[derive(Debug, Deserialize)]
struct WireOpenErApi {
    result: String,
    #[serde(rename = "base_code")]
    base_code: String,
    #[serde(rename = "time_last_update_unix")]
    time_last_update_unix: i64,
    rates: BTreeMap<String, Number>,
}

/// Parses a complete Frankfurter v2 response into one-provider snapshot.
///
/// Every requested quote must appear exactly once, every row must carry the
/// requested base, and no unexpected quote is accepted. Any deviation is a
/// failure, which the caller turns into the fallback decision.
fn parse_frankfurter(
    rows: Vec<WireFrankfurterRate>,
    fetched_at: Timestamp,
) -> Result<FxSnapshot, DataError> {
    if rows.is_empty() {
        return Err(DataError::Protocol {
            message: "Frankfurter v2 /rates returned no rows".to_owned(),
        });
    }

    let mut rates = BTreeMap::new();
    for row in rows {
        let base = parse_currency(&row.base, "base")?;
        if base != REPORTING_BASE {
            return Err(DataError::Protocol {
                message: format!(
                    "Frankfurter returned base {} for a {} request",
                    base.as_str(),
                    REPORTING_BASE.as_str()
                ),
            });
        }
        let quote = parse_currency(&row.quote, "quote")?;
        if !REPORTING_QUOTES.contains(&quote) {
            return Err(DataError::Protocol {
                message: format!("Frankfurter returned unrequested quote {}", quote.as_str()),
            });
        }
        let rate = parse_rate_number(&row.rate, quote)?;
        let as_of = row
            .date
            .parse::<Date>()
            .map_err(|error| DataError::Protocol {
                message: format!(
                    "Frankfurter {} as_of {:?}: {error}",
                    quote.as_str(),
                    row.date
                ),
            })?;
        let previous = rates.insert(
            quote,
            FxRate {
                base,
                quote,
                rate,
                as_of,
                provider: FxProvider::Frankfurter,
            },
        );
        if previous.is_some() {
            return Err(DataError::Protocol {
                message: format!("Frankfurter returned {} twice", quote.as_str()),
            });
        }
    }

    let missing: Vec<&str> = REPORTING_QUOTES
        .iter()
        .filter(|quote| !rates.contains_key(quote))
        .map(|quote| quote.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(DataError::Protocol {
            message: format!(
                "Frankfurter v2 /rates omitted requested quotes: {}",
                missing.join(", ")
            ),
        });
    }

    Ok(FxSnapshot {
        base: REPORTING_BASE,
        rates,
        fetched_at,
        provider: FxProvider::Frankfurter,
        status: FxStatus::Live,
    })
}

/// Parses a complete open.er-api v6 response into one-provider snapshot.
///
/// `result` must be `"success"`, the base must match, and every requested quote
/// must exist. The provider publishes one daily timestamp, so it becomes the
/// `as_of` date of every parsed pair.
fn parse_open_er_api(wire: &WireOpenErApi, fetched_at: Timestamp) -> Result<FxSnapshot, DataError> {
    if wire.result != "success" {
        return Err(DataError::Protocol {
            message: format!("open.er-api result {:?} is not \"success\"", wire.result),
        });
    }
    let base = parse_currency(&wire.base_code, "base_code")?;
    if base != REPORTING_BASE {
        return Err(DataError::Protocol {
            message: format!(
                "open.er-api returned base {} for a {} request",
                base.as_str(),
                REPORTING_BASE.as_str()
            ),
        });
    }
    let as_of = timestamp_to_date(wire.time_last_update_unix)?;

    let mut rates = BTreeMap::new();
    for quote in REPORTING_QUOTES {
        let Some(raw) = wire.rates.get(quote.as_str()) else {
            return Err(DataError::Protocol {
                message: format!("open.er-api omitted requested quote {}", quote.as_str()),
            });
        };
        rates.insert(
            quote,
            FxRate {
                base,
                quote,
                rate: parse_rate_number(raw, quote)?,
                as_of,
                provider: FxProvider::OpenErApi,
            },
        );
    }

    Ok(FxSnapshot {
        base: REPORTING_BASE,
        rates,
        fetched_at,
        provider: FxProvider::OpenErApi,
        status: FxStatus::Live,
    })
}

/// Parses a currency code from a provider field, failing closed.
fn parse_currency(raw: &str, field: &'static str) -> Result<Currency, DataError> {
    raw.parse::<Currency>()
        .map_err(|error| DataError::Protocol {
            message: format!("FX {field} {raw:?}: {error}"),
        })
}

/// Parses a JSON number as an exact decimal, rejecting zero and negatives.
///
/// The number is formatted with its shortest round-trip decimal form first, so
/// a JSON float never becomes an `f64` in the money path.
fn parse_rate_number(raw: &Number, quote: Currency) -> Result<Decimal, DataError> {
    let text = raw.to_string();
    let rate = Decimal::from_str_exact(&text)
        .or_else(|_| Decimal::from_scientific(&text))
        .map_err(|error| DataError::Protocol {
            message: format!(
                "FX {} rate {text:?} is not an exact decimal: {error}",
                quote.as_str()
            ),
        })?;
    if rate <= Decimal::ZERO {
        return Err(DataError::Protocol {
            message: format!("FX {} rate {text:?} is not positive", quote.as_str()),
        });
    }
    Ok(rate)
}

/// Converts an epoch-second publication stamp into its UTC calendar date.
fn timestamp_to_date(seconds: i64) -> Result<Date, DataError> {
    if seconds <= 0 {
        return Err(DataError::Protocol {
            message: format!(
                "open.er-api time_last_update_unix {seconds} is not a valid epoch second"
            ),
        });
    }
    let timestamp = Timestamp::from_second(seconds).map_err(|error| DataError::Protocol {
        message: format!("open.er-api time_last_update_unix {seconds}: {error}"),
    })?;
    Ok(timestamp.to_zoned(TimeZone::UTC).date())
}
