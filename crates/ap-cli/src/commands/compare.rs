//! `algopal bots compare`: what the paper bots did, against a backtest of the same
//! bars.
//!
//! This is the last proof Phase 5 asks for: the results of a recorded week may be
//! no further apart than the cost model allows (see [`ap_backtest::divergence`]).
//! The command only reads the ledger and the bot registry, so it can run while the
//! daemon trades.
//!
//! # Like with like
//!
//! - The bars are the venue's own candles, from the history store and, where that
//!   is behind, from the venue. What is fetched is stored. A venue keeps only its
//!   newest bars (Hyperliquid 5,000, three and a half days of minutes), so a week
//!   of them has to be collected by running this every few days.
//! - The daemon records the close of every bar it hands to the bots. The backtest
//!   decides only on those bars: a bar that closed while the computer slept gives
//!   it no signal either (D-104, D-105).
//! - A bot sized by risk is compared with a backtest of the same capital, risk and
//!   stop. A bot with a fixed size has the backtest's trades scaled to that size.
//!
//! Neither the ledger nor the registry records when a bot was paused, so the
//! backtest of a paused bot makes trades that the bot could not make.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ap_backtest::{
    Agreement, BacktestRequest, BacktestTrade, Divergence, LiveConditions, Pair, RoundTrip,
    compare, round_trips, run_backtest_under,
};
use ap_core::enums::{Actor, OrderType, Timeframe};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, LedgerEntry};
use ap_core::money::Price;
use ap_core::types::{Candle, Fill};
use ap_core::{AccountId, BotId, IntentId, LedgerEvent, OrderId};
use ap_engine::bars::{bar_millis, bucket_start};
use ap_engine::{
    BotSize, BotSpec, BotState, LATEST_DECISION, PersistedBot, RegistryFile, UnfilledSeries,
};
use ap_store::EventStore;
use ap_store::projection::InstrumentSpec;
use jiff::{SignedDuration, Timestamp};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};

use crate::cli::BotCompareArgs;
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::account::require_ledger;
use super::backtest::{REFERENCE_FEE_BPS, REFERENCE_INITIAL_CAPITAL, REFERENCE_SLIPPAGE_BPS};
use super::feed::FeedVenue;
use super::ledger::{EXIT_BLOCKED, LedgerContext, now_ms, path_text, store_error};
use super::windows::Windows;
use super::{Dispatched, timeframe_name};

/// How many events one read of the ledger takes.
const PAGE: usize = 2_000;

/// How many of a bot's trades that do not match are printed. `--json` has all.
const SHOWN: usize = 10;

/// Run `bots compare`.
///
/// Exits [`EXIT_BLOCKED`] when a bot is further from its backtest than the cost
/// model allows.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger, the registry or the bars cannot be read,
/// or an id is not a bot of this ledger.
pub(super) async fn run(
    context: &LedgerContext,
    args: &BotCompareArgs,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    require_ledger(context)?;
    let venue =
        FeedVenue::parse(&args.venue).map_err(|reason| CliError::validation("venue", reason))?;
    let windows = Windows::for_feed(venue)?;
    compare_bots(context, &args.ids, &windows, now_ms(), out).await
}

/// Compares the bots named by `ids`, or all of them, with their backtests up to
/// `now`.
///
/// # Errors
///
/// Those of [`run`].
pub(super) async fn compare_bots(
    context: &LedgerContext,
    ids: &[String],
    windows: &Windows,
    now: Timestamp,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let bots = selected(&context.store_path, ids)?;
    if bots.is_empty() {
        out.text("no bots")?;
    }
    let record = Record::read(&context.store_path, context.account)?;
    let registry = InstrumentRegistry::load().map_err(|error| {
        CliError::new(ErrorKind::Config, format!("instrument registry: {error}"))
    })?;

    let mut lives: Vec<(PersistedBot, Life)> = Vec::new();
    for bot in bots {
        match Life::of(&bot.spec, now) {
            Some(life) => lives.push((bot, life)),
            None => out.text(&format!(
                "{}  no bar has closed since it was created",
                bot.spec.name
            ))?,
        }
    }
    let mut series: BTreeMap<(String, Timeframe), usize> = BTreeMap::new();
    for (bot, life) in &lives {
        let key = (bot.spec.symbol.clone(), bot.spec.timeframe);
        let wanted = series.entry(key).or_default();
        *wanted = (bot.spec.window_bars + life.bars).max(*wanted);
    }
    let mut candles = BTreeMap::new();
    for ((symbol, timeframe), bars) in series {
        let until = bar_millis(timeframe).map_or(now, |width| bucket_start(now, width));
        let wanted = UnfilledSeries {
            symbol: symbol.clone(),
            timeframe,
            bars,
            until,
        };
        let loaded = windows.closed_before(&wanted).await?;
        candles.insert((symbol, timeframe), loaded);
    }

    let mut reports = Vec::new();
    for (bot, life) in lives {
        let spec = &bot.spec;
        let multiplier = registry
            .get(&spec.symbol)
            .and_then(|instrument| InstrumentSpec::from_instrument(instrument).ok())
            .map_or(Decimal::ONE, |spec| spec.multiplier);
        let bars = candles
            .get(&(spec.symbol.clone(), spec.timeframe))
            .map_or(&[][..], Vec::as_slice);
        reports.push(Report::new(
            bot, &life, bars, &record, multiplier, windows, now,
        )?);
    }

    for report in &reports {
        report.print(out)?;
    }
    let outside: Vec<&str> = reports
        .iter()
        .filter(|report| !report.divergence.is_within_costs())
        .map(|report| report.bot.spec.name.as_str())
        .collect();
    if !reports.is_empty() {
        out.text(&if outside.is_empty() {
            "every bot is within the cost model of its backtest".to_owned()
        } else {
            format!("outside the cost model: {}", outside.join(", "))
        })?;
    }
    let done = Dispatched::done(json!({
        "store": path_text(&context.store_path),
        "comparedAt": now.as_millisecond(),
        "withinCosts": outside.is_empty(),
        "bots": reports.iter().map(Report::data).collect::<Vec<Value>>(),
    }));
    Ok(if outside.is_empty() {
        done
    } else {
        done.with_exit(EXIT_BLOCKED)
    })
}

/// The bots of the ledger at `store` that `ids` names; all of them without ids.
fn selected(store: &Path, ids: &[String]) -> Result<Vec<PersistedBot>, CliError> {
    let bots = RegistryFile::beside_ledger(store)
        .load()
        .map_err(|error| CliError::new(ErrorKind::Config, error.to_string()))?;
    if ids.is_empty() {
        return Ok(bots);
    }
    ids.iter()
        .map(|id| {
            let found = id
                .parse::<BotId>()
                .ok()
                .and_then(|id| bots.iter().find(|bot| bot.spec.id == id));
            found
                .cloned()
                .ok_or_else(|| CliError::validation("id", format!("unknown bot {id}")))
        })
        .collect()
}

/// The bars that have closed since a bot was created.
#[derive(Debug, Clone, Copy)]
struct Life {
    /// Open time of the first one, in which the bot was created.
    first: Timestamp,
    /// How many there are.
    bars: usize,
    /// How long one is, in milliseconds.
    width: i64,
}

impl Life {
    /// `None` before the first bar has closed. A bot's id holds the time it was
    /// created.
    fn of(spec: &BotSpec, now: Timestamp) -> Option<Self> {
        let width = bar_millis(spec.timeframe)?;
        let created = i64::try_from(spec.id.timestamp_ms()).ok()?;
        let first = bucket_start(Timestamp::from_millisecond(created).ok()?, width);
        let passed = bucket_start(now, width).as_millisecond() - first.as_millisecond();
        let bars = usize::try_from(passed / width)
            .ok()
            .filter(|bars| *bars > 0)?;
        Some(Self { first, bars, width })
    }

    /// When the bar that opened at `open` closed.
    fn close_of(&self, open: Timestamp) -> Option<Timestamp> {
        open.checked_add(SignedDuration::from_millis(self.width))
            .ok()
    }
}

/// An order the risk checks refused.
#[derive(Debug, Clone)]
struct Refusal {
    at: Timestamp,
    reason: String,
}

/// What one bot did.
#[derive(Debug, Default)]
struct Activity {
    fills: Vec<Fill>,
    stops: BTreeSet<OrderId>,
    refused: Vec<Refusal>,
}

/// What a ledger says about its bots and the bars they saw.
#[derive(Debug, Default)]
struct Record {
    /// The close of every bar that reached the bots in time, by instrument and
    /// closing time.
    closes: BTreeMap<String, BTreeMap<Timestamp, Price>>,
    bots: BTreeMap<BotId, Activity>,
    /// The bot and the time of each intent, for the refusals that name one.
    intents: BTreeMap<IntentId, (BotId, Timestamp)>,
}

impl Record {
    /// Reads the whole ledger at `path`.
    fn read(path: &Path, account: AccountId) -> Result<Self, CliError> {
        let store = EventStore::open(path).map_err(store_error)?;
        let mut record = Self::default();
        let mut next = 1;
        loop {
            let events = store.read_range(next, PAGE).map_err(store_error)?;
            let Some(last) = events.last() else {
                return Ok(record);
            };
            next = last.seq + 1;
            for event in events {
                if event.entry.account == account {
                    record.take(event.entry);
                }
            }
        }
    }

    fn take(&mut self, entry: LedgerEntry) {
        match entry.event {
            // The engine writes one mark for every bar it closes, stamped with the
            // end of the bar. One that came late caused no order (D-105).
            LedgerEvent::MarkUpdated {
                symbol,
                mark,
                observed_at,
            } if entry.actor == Actor::System
                && entry.at.duration_since(observed_at) <= LATEST_DECISION =>
            {
                self.closes
                    .entry(symbol)
                    .or_default()
                    .insert(observed_at, mark);
            }
            LedgerEvent::IntentCreated {
                book: BookId::Bot(bot),
                intent,
            } => {
                self.intents.insert(intent.id, (bot, entry.at));
            }
            LedgerEvent::IntentRejected { intent_id, reason } => {
                if let Some((bot, at)) = self.intents.get(&intent_id) {
                    let refusal = Refusal { at: *at, reason };
                    self.bots.entry(*bot).or_default().refused.push(refusal);
                }
            }
            LedgerEvent::OrderSubmitted {
                book: BookId::Bot(bot),
                order,
            } if order.order_type == OrderType::StopLoss => {
                self.bots.entry(bot).or_default().stops.insert(order.id);
            }
            LedgerEvent::OrderFilled {
                book: BookId::Bot(bot),
                fill,
            } => self.bots.entry(bot).or_default().fills.push(*fill),
            LedgerEvent::PaperAccountReset { .. } => self.bots.clear(),
            _ => {}
        }
    }
}

/// One bot next to its backtest.
#[derive(Debug)]
struct Report {
    bot: PersistedBot,
    since: Timestamp,
    /// Bars that closed since then.
    closed: usize,
    /// Those that reached the bot in time.
    seen: usize,
    /// Those the venue and the store do not have.
    missing: usize,
    /// How far each seen bar's close was from the venue's, in basis points,
    /// smallest first.
    closes_apart: Vec<f64>,
    divergence: Divergence,
    /// For each pair that does not match, what the ledger says about it.
    reasons: Vec<Option<String>>,
}

impl Report {
    fn new(
        bot: PersistedBot,
        life: &Life,
        candles: &[Candle],
        record: &Record,
        multiplier: Decimal,
        windows: &Windows,
        now: Timestamp,
    ) -> Result<Self, CliError> {
        let spec = &bot.spec;
        let own = candles.partition_point(|candle| candle.time < life.first);
        let candles = &candles[own.saturating_sub(spec.window_bars)..];
        let own = candles.partition_point(|candle| candle.time < life.first);

        let nothing = BTreeMap::new();
        let closes = record.closes.get(&spec.symbol).unwrap_or(&nothing);
        let live_close = |candle: &Candle| {
            life.close_of(candle.time)
                .and_then(|closed_at| closes.get(&closed_at))
        };
        let mut seen = vec![false; own];
        seen.extend(candles[own..].iter().map(|bar| live_close(bar).is_some()));
        let mut closes_apart: Vec<f64> = candles[own..]
            .iter()
            .filter_map(|bar| Some(gap_bps(*live_close(bar)?, bar.close)))
            .collect();
        closes_apart.sort_by(f64::total_cmp);

        let nothing = Activity::default();
        let activity = record.bots.get(&spec.id).unwrap_or(&nothing);
        let bar_open = |instant| bucket_start(instant, life.width);
        // The backtest knows nothing of a bar that is not over, so what the bot did
        // in it waits for the next comparison.
        let current = bar_open(now);
        let fills: Vec<Fill> = activity
            .fills
            .iter()
            .filter(|fill| bar_open(fill.filled_at) < current)
            .cloned()
            .collect();
        let paper = round_trips(&fills, multiplier, &activity.stops, bar_open);
        let conditions = LiveConditions {
            window_bars: spec.window_bars,
            seen: &seen,
        };
        let backtest = backtest(spec, candles, windows, now, &conditions)?;
        let divergence = compare(&paper, &backtest);
        let reasons = divergence
            .pairs
            .iter()
            .map(|pair| reason(pair, life, activity, candles, closes))
            .collect();
        Ok(Self {
            since: life.first,
            closed: life.bars,
            seen: closes_apart.len(),
            missing: life.bars.saturating_sub(candles.len() - own),
            closes_apart,
            divergence,
            reasons,
            bot,
        })
    }

    fn print(&self, out: &mut Output) -> Result<(), CliError> {
        let spec = &self.bot.spec;
        let result = &self.divergence;
        out.text(&format!(
            "{}  {} {}  {}  {}",
            spec.name,
            spec.symbol,
            timeframe_name(spec.timeframe),
            spec.strategy,
            spec.size
        ))?;
        if self.bot.state != BotState::Running {
            out.text(&format!(
                "  the bot is {}; the backtest goes on trading from when it stopped",
                self.bot.state
            ))?;
        }
        let apart = self.closes_apart.last().map_or_else(String::new, |worst| {
            format!(
                "; closes {:.2} bps from the venue's at the median, {worst:.2} at most",
                self.closes_apart[self.closes_apart.len() / 2]
            )
        });
        out.text(&format!(
            "  bars    {} since {}, {} seen live{apart}",
            self.closed, self.since, self.seen
        ))?;
        if self.missing > 0 {
            out.text(&format!(
                "  {} bars are missing from the history store and no longer at the venue, so trades in them cannot be compared",
                self.missing
            ))?;
        }
        out.text(&format!(
            "  trades  {} the same, {} different, {} only in paper, {} only in the backtest, {} still open",
            result.count(Agreement::Same),
            result.count(Agreement::Different),
            result.count(Agreement::PaperOnly),
            result.count(Agreement::BacktestOnly),
            result.pairs.iter().filter(|pair| pair.is_open()).count()
        ))?;
        if let Some(gap) = self.worst_price_gap() {
            out.text(&format!(
                "  prices  at most {gap:.2} bps apart in the trades that are the same"
            ))?;
        }
        out.text(&format!(
            "  result  paper ${:.2}, backtest ${:.2}: ${:.2} apart, and the costs in the backtest are ${:.2} -> {}",
            result.paper_net,
            result.backtest_net,
            result.difference().abs(),
            result.modelled_costs,
            if result.is_within_costs() {
                "within the cost model"
            } else {
                "OUTSIDE the cost model"
            }
        ))?;
        let unlike: Vec<_> = self
            .pairs()
            .filter(|(pair, _)| pair.agreement != Agreement::Same)
            .collect();
        let hidden = unlike.len().saturating_sub(SHOWN);
        if hidden > 0 {
            out.text(&format!(
                "  {hidden} older differences not shown; --json has them"
            ))?;
        }
        for (pair, reason) in &unlike[hidden..] {
            out.text(&format!("  {}", describe(pair, reason.as_deref())))?;
        }
        Ok(())
    }

    fn pairs(&self) -> impl Iterator<Item = (&Pair, &Option<String>)> {
        self.divergence.pairs.iter().zip(&self.reasons)
    }

    fn worst_price_gap(&self) -> Option<f64> {
        self.divergence
            .closed()
            .filter(|pair| pair.agreement == Agreement::Same)
            .filter_map(Pair::price_gap_bps)
            .max_by(f64::total_cmp)
    }

    fn data(&self) -> Value {
        let spec = &self.bot.spec;
        let result = &self.divergence;
        json!({
            "id": spec.id.to_string(),
            "name": spec.name,
            "symbol": spec.symbol,
            "timeframe": timeframe_name(spec.timeframe),
            "strategy": spec.strategy.as_str(),
            "state": self.bot.state.as_str(),
            "since": self.since.as_millisecond(),
            "bars": { "closed": self.closed, "seen": self.seen, "missing": self.missing },
            "closesApartBps": self.closes_apart.last().map(|worst| json!({
                "median": self.closes_apart[self.closes_apart.len() / 2],
                "max": worst,
            })),
            "trades": {
                "same": result.count(Agreement::Same),
                "different": result.count(Agreement::Different),
                "paperOnly": result.count(Agreement::PaperOnly),
                "backtestOnly": result.count(Agreement::BacktestOnly),
                "open": result.pairs.iter().filter(|pair| pair.is_open()).count(),
            },
            "worstPriceGapBps": self.worst_price_gap(),
            "paperNet": result.paper_net,
            "backtestNet": result.backtest_net,
            "difference": result.difference(),
            "modelledCosts": result.modelled_costs,
            "withinCosts": result.is_within_costs(),
            "pairs": self.pairs().map(|(pair, reason)| json!({
                "agreement": pair.agreement,
                "paper": pair.paper,
                "backtest": pair.backtest,
                "reason": reason,
            })).collect::<Vec<Value>>(),
        })
    }
}

/// The trades a backtest makes in `spec`'s place.
fn backtest(
    spec: &BotSpec,
    candles: &[Candle],
    windows: &Windows,
    now: Timestamp,
    conditions: &LiveConditions<'_>,
) -> Result<Vec<BacktestTrade>, CliError> {
    let number = |value: Decimal| value.to_f64().unwrap_or(f64::NAN);
    let (capital, risk_pct, fixed) = match spec.size {
        BotSize::Risk {
            capital_usd,
            risk_pct,
        } => (number(capital_usd), number(risk_pct), None),
        BotSize::Fixed { qty } => (REFERENCE_INITIAL_CAPITAL, 1.0, Some(number(qty.amount()))),
    };
    let request = BacktestRequest {
        symbol: spec.symbol.clone(),
        timeframe: spec.timeframe,
        strategy_id: spec.strategy,
        initial_capital: capital,
        fee_bps: REFERENCE_FEE_BPS,
        slippage_bps: REFERENCE_SLIPPAGE_BPS,
        risk_per_trade_pct: risk_pct,
        stop_loss_atr_mult: number(spec.stop_atr_mult),
    };
    let result = run_backtest_under(&request, candles, windows.venue(), now, conditions)
        .map_err(|error| CliError::validation("bars", error.to_string()))?;
    let mut trades = result.trades;
    if let Some(qty) = fixed {
        for trade in &mut trades {
            let scale = qty / trade.qty;
            trade.qty = qty;
            for amount in [
                &mut trade.gross_pnl,
                &mut trade.fees,
                &mut trade.slippage_cost,
                &mut trade.net_pnl,
            ] {
                *amount *= scale;
            }
        }
    }
    Ok(trades)
}

/// How far `live` is from the `venue`'s price, in basis points.
fn gap_bps(live: Price, venue: Price) -> f64 {
    let (live, venue) = (live.amount(), venue.amount());
    ((live - venue) / venue * Decimal::from(10_000))
        .abs()
        .to_f64()
        .unwrap_or(f64::NAN)
}

/// Why the two sides of `pair` are not the same trade, as far as the ledger knows:
/// an order that was refused where the backtest traded, or a bar that closed
/// elsewhere than at the venue right before the sides went apart.
fn reason(
    pair: &Pair,
    life: &Life,
    activity: &Activity,
    candles: &[Candle],
    closes: &BTreeMap<Timestamp, Price>,
) -> Option<String> {
    if pair.agreement == Agreement::Same {
        return None;
    }
    let sides = [&pair.paper, &pair.backtest];
    let exit = |trade: &RoundTrip| trade.exit.as_ref().map(|exit| exit.time);
    let mut moments: Vec<Timestamp> = sides
        .iter()
        .filter_map(|trade| trade.as_ref())
        .flat_map(|trade| [Some(trade.entry_time), exit(trade)])
        .flatten()
        .collect();
    // Where both sides did the same there is nothing to explain.
    if let [Some(paper), Some(backtest)] = sides
        && paper.entry_time == backtest.entry_time
    {
        moments.retain(|moment| *moment != paper.entry_time);
    }
    moments.sort();
    let refused = activity.refused.iter().find(|refusal| {
        let bar = bucket_start(refusal.at, life.width);
        moments.contains(&bar)
    });
    if let Some(refusal) = refused {
        return Some(format!("the bot's order was refused: {}", refusal.reason));
    }
    let moment = moments.first()?;
    let heard = closes.get(moment)?;
    let before = candles
        .iter()
        .find(|candle| life.close_of(candle.time) == Some(*moment))?;
    Some(format!(
        "the bar before closed at {heard} live and at {} at the venue, {:.2} bps apart",
        before.close,
        gap_bps(*heard, before.close)
    ))
}

/// One line about a pair that does not match.
fn describe(pair: &Pair, reason: Option<&str>) -> String {
    let side = |name: &str, trade: &Option<RoundTrip>| {
        trade.as_ref().map(|trade| {
            let end = trade.exit.as_ref().map_or_else(
                || "still open".to_owned(),
                |exit| {
                    format!(
                        "{} @ {:.2}{} ${:.2}",
                        exit.time,
                        exit.price,
                        if exit.stopped { " (stop)" } else { "" },
                        exit.net_pnl
                    )
                },
            );
            format!(
                "{name} {} @ {:.2} -> {end}",
                trade.entry_time, trade.entry_price
            )
        })
    };
    let label = match pair.agreement {
        Agreement::Same => "same",
        Agreement::Different => "different",
        Agreement::PaperOnly => "only in paper",
        Agreement::BacktestOnly => "only in the backtest",
    };
    let sides = [
        side("paper", &pair.paper),
        side("backtest", &pair.backtest),
        reason.map(str::to_owned),
    ];
    let sides: Vec<String> = sides.into_iter().flatten().collect();
    format!("{label}: {}", sides.join("; "))
}
