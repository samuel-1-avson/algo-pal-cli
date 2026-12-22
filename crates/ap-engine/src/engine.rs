//! The engine: the bot registry and the one path from a closed bar to the OMS.
//!
//! [`Engine`] owns every bot's record, its runner and its bounded window, and
//! the paper bar builder that feeds those windows from marks. It never touches
//! the ledger directly: a decision goes through
//! [`execute`](crate::execution::execute), which previews and confirms it as
//! `Actor::Bot(id)`, so golden rule 6 still holds with the engine in the middle.
//!
//! # One poll
//!
//! The daemon's pump calls, in order:
//!
//! 1. [`Engine::observe_mark`] for each mark it accepted this tick, or
//!    [`Engine::observe_trade`] for a trade, which also carries volume,
//! 2. [`Engine::close_due`] so a bar closes on the boundary even with no new
//!    mark,
//! 3. [`Engine::on_bar`] for each closed bar, which evaluates every running bot
//!    on that series and routes its decision,
//! 4. [`Engine::protect`], which gives every open position the stop it lacks.
//!
//! Bars are evaluated in the order they closed, and a bot sees each one once
//! (the runner's window is the dedupe: a bar older than the window's tail is
//! refused there).
//!
//! # Restart
//!
//! The registry is engine state, not trading state, so it is persisted beside
//! the ledger as a JSON document by the caller that owns the daemon (D-080) and
//! rehydrated with [`Engine::restore`]. A change that leads to trading is saved
//! before it takes effect: [`Engine::after`], [`Engine::after_all`] and
//! [`Engine::after_create`] say what to save (D-181). Windows are not persisted.
//! [`Engine::unfilled`] names the series whose running bots have not seen the
//! bars from before they started, and [`Engine::fill`] takes those bars from
//! whoever can look them up (B-66). Until then, and without such a source, a bot
//! warms up from the bars that close while it runs.
//!
//! # Gaps
//!
//! A computer that sleeps and a feed that is down leave bars out of the windows
//! of bots that go on running. `unfilled` names their series too (B-68). The bar
//! that was being built when the computer fell asleep closes when it wakes; no
//! bot acts on a bar that [closed late](closed_late).
//!
//! # Failures
//!
//! A control the lifecycle refuses (pause a stopped bot) is an error and leaves
//! the state alone. A decision that the OMS cannot execute — a store fault, not
//! a risk block — halts the bot with the error as its reason, because a bot that
//! cannot trade must not keep trying every bar.

use std::collections::BTreeMap;

use ap_core::enums::{Actor, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_core::{BookId, BotId, LedgerEvent, OrderId};
use ap_oms::{OmsError, OmsService};
use ap_strategy::StrategySignal;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bars::MarkBarBuilder;
use crate::bot::{BotControl, BotRecord, BotSpec, BotState, BotTransitionError, SpecError};
use crate::event::{BarClose, BotDecision};
use crate::execution::{Executed, execute, protect};
use crate::runner::{BotRunner, WarmUpError};
use crate::shadow_arena::{Market, ShadowArena, ShadowScoreboard};

/// How long after its end a bar may still cause an order.
pub const LATEST_DECISION: SignedDuration = SignedDuration::from_mins(1);

/// Records a closed bar's close as its symbol's mark.
///
/// The projection values every non-flat position at its stored mark and
/// refuses an append that would leave one unmarked. Feed prints are not
/// audited (D-077), so without this the first fill opens a position the ledger
/// cannot value and every later append fails — that is how P5b-E07 run 2 died
/// (D-086). One mark per symbol per closed bar is bounded (three symbols at 1m
/// is about 4.3k events a day) and keeps day-roll equity fresh.
///
/// # Errors
///
/// [`OmsError`] from the append: a mark older than the stored one, a symbol
/// outside the registry, or a store fault.
pub fn record_bar_mark(
    oms: &mut OmsService,
    bar: &BarClose,
    now: Timestamp,
) -> Result<(), OmsError> {
    let observed_at = bar_closed_at(bar).map_or(now, |closed_at| closed_at.min(now));
    oms.update_mark(
        Actor::System,
        &bar.symbol,
        bar.candle.close,
        observed_at,
        now,
    )
}

/// Whether `bar` ended too long before `now` to act on it.
///
/// A backtest trades at the open that follows the bar. A minute later the price
/// is another one, and after a night's sleep so is the market.
#[must_use]
pub fn closed_late(bar: &BarClose, now: Timestamp) -> bool {
    bar_closed_at(bar).is_some_and(|closed_at| now.duration_since(closed_at) > LATEST_DECISION)
}

/// The instant `bar` closed, when its width is known.
fn bar_closed_at(bar: &BarClose) -> Option<Timestamp> {
    let width = crate::bars::bar_millis(bar.timeframe)?;
    let closed = bar.candle.time.as_millisecond().checked_add(width)?;
    Timestamp::from_millisecond(closed).ok()
}

/// Why an engine operation was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    /// A bot with this id already exists.
    #[error("bot {id} already exists")]
    DuplicateBot {
        /// The clashing id.
        id: BotId,
    },
    /// No bot has this id.
    #[error("unknown bot {id}")]
    UnknownBot {
        /// The id as asked for.
        id: BotId,
    },
    /// The spec is invalid.
    #[error(transparent)]
    Spec(#[from] SpecError),
    /// The lifecycle table has no edge for this control.
    #[error(transparent)]
    Transition(#[from] BotTransitionError),
}

/// What one bot did with one closed bar.
#[derive(Debug, Clone)]
pub struct BotOutcome {
    /// The bot.
    pub bot: BotId,
    /// What it decided.
    pub decision: BotDecision,
    /// What the OMS did with the decision, or why the bridge failed.
    pub executed: Result<Executed, String>,
}

/// A persisted bot: the spec plus where the lifecycle left it.
///
/// The window is deliberately absent; see the module docs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedBot {
    /// The definition.
    pub spec: BotSpec,
    /// The state at shutdown.
    pub state: BotState,
    /// Why it was halted, if it was.
    pub halt_reason: Option<String>,
}

impl From<&BotRecord> for PersistedBot {
    fn from(record: &BotRecord) -> Self {
        Self {
            spec: record.spec().clone(),
            state: record.state(),
            halt_reason: record.halt_reason().map(str::to_owned),
        }
    }
}

/// Counts and series for `engine status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineStatus {
    /// How many bots exist.
    pub total: usize,
    /// How many are `Running`.
    pub running: usize,
    /// How many are `Paused`.
    pub paused: usize,
    /// How many are `Halted`.
    pub halted: usize,
    /// How many are `Stopped`.
    pub stopped: usize,
    /// How many are `Created`.
    pub created: usize,
    /// The watched series and how many bars each has closed.
    pub series: Vec<SeriesStatus>,
}

/// One watched series in [`EngineStatus`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesStatus {
    /// Instrument.
    pub symbol: String,
    /// Bar size.
    pub timeframe: Timeframe,
    /// Bars closed since the series started being watched.
    pub bars: u64,
}

/// The bars that running bots on one series have not seen; see
/// [`Engine::unfilled`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfilledSeries {
    /// Instrument.
    pub symbol: String,
    /// Bar size.
    pub timeframe: Timeframe,
    /// How many bars the largest window on the series holds.
    pub bars: usize,
    /// Open time of the bar being built: the bars wanted are the closed ones
    /// before it.
    pub until: Timestamp,
}

/// The bot registry and the bar-to-order path.
#[derive(Debug, Default)]
pub struct Engine {
    bots: BTreeMap<BotId, BotRunner>,
    bars: MarkBarBuilder,
    shadows: BTreeMap<BotId, ShadowArena>,
}

impl Engine {
    /// An engine with no bots.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a bot in [`BotState::Created`] and starts building its series.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::DuplicateBot`] when the id is taken and
    /// [`EngineError::Spec`] when the spec is invalid.
    pub fn create(&mut self, spec: BotSpec) -> Result<BotRecord, EngineError> {
        if self.bots.contains_key(&spec.id) {
            return Err(EngineError::DuplicateBot { id: spec.id });
        }
        let runner = BotRunner::new(BotRecord::new(spec)?);
        self.add_shadow(&runner)?;
        self.bars
            .watch(&runner.spec().symbol, runner.spec().timeframe);
        let reply = runner.record().clone();
        self.bots.insert(reply.spec().id, runner);
        Ok(reply)
    }

    /// Rehydrates a persisted registry.
    ///
    /// Every bot is inserted as it was; a `Running` one evaluates the next bar
    /// that closes. A duplicate in `records` keeps the first.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::Spec`] when a persisted spec no longer validates.
    pub fn restore(&mut self, records: Vec<PersistedBot>) -> Result<Vec<BotId>, EngineError> {
        let mut restored = Vec::new();
        for persisted in records {
            if self.bots.contains_key(&persisted.spec.id) {
                continue;
            }
            let record =
                BotRecord::restore(persisted.spec, persisted.state, persisted.halt_reason)?;
            let runner = BotRunner::new(record);
            self.add_shadow(&runner)?;
            self.bars
                .watch(&runner.spec().symbol, runner.spec().timeframe);
            let id = runner.spec().id;
            self.bots.insert(id, runner);
            restored.push(id);
        }
        Ok(restored)
    }

    fn add_shadow(&mut self, runner: &BotRunner) -> Result<(), SpecError> {
        if let Some(arena) = ShadowArena::new(runner.spec())? {
            self.shadows.insert(runner.spec().id, arena);
        }
        Ok(())
    }

    /// The comparison for a configured bot, including its pre-first-bar state.
    #[must_use]
    pub fn shadow_scoreboard(&self, id: BotId) -> Option<&ShadowScoreboard> {
        self.shadows.get(&id).map(|arena| &arena.scoreboard)
    }

    /// Applies one control to one bot.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::UnknownBot`] for an unknown id and
    /// [`EngineError::Transition`] when the lifecycle refuses the control.
    pub fn control(&mut self, id: BotId, control: &BotControl) -> Result<BotRecord, EngineError> {
        let Some(runner) = self.bots.get_mut(&id) else {
            return Err(EngineError::UnknownBot { id });
        };
        runner.apply(control)?;
        if !runner.state().can_evaluate()
            && let Some(arena) = self.shadows.get_mut(&id)
        {
            arena.interrupt();
        }
        if runner.state() == BotState::Stopped {
            let record = runner.record().clone();
            self.release_series(record.spec());
            return Ok(record);
        }
        Ok(runner.record().clone())
    }

    /// Stops building the series of a stopped bot, unless another bot needs it.
    ///
    /// Every bot that is not stopped for good may evaluate it again: a paused
    /// one resumes and a halted one is cleared (AP-008).
    fn release_series(&mut self, stopped: &BotSpec) {
        let needed = self.bots.values().any(|runner| {
            runner.state() != BotState::Stopped
                && runner.spec().symbol == stopped.symbol
                && runner.spec().timeframe == stopped.timeframe
        });
        if !needed {
            self.bars.unwatch(&stopped.symbol, stopped.timeframe);
        }
    }

    /// Applies a control to every bot the lifecycle accepts it for.
    ///
    /// This is `engine pause` / `engine resume`: bots the table refuses (a
    /// halted bot ignores `resume`, a stopped one ignores everything) are left
    /// alone and reported by their absence.
    pub fn control_all(&mut self, control: &BotControl) -> Vec<BotId> {
        let ids: Vec<BotId> = self.bots.keys().copied().collect();
        let mut changed = Vec::new();
        for id in ids {
            let Some(runner) = self.bots.get_mut(&id) else {
                continue;
            };
            if runner.apply(control).is_ok() {
                if !runner.state().can_evaluate()
                    && let Some(arena) = self.shadows.get_mut(&id)
                {
                    arena.interrupt();
                }
                if runner.state() == BotState::Stopped {
                    let spec = runner.spec().clone();
                    self.release_series(&spec);
                }
                changed.push(id);
            }
        }
        changed
    }

    /// Every bot, in id order.
    #[must_use]
    pub fn list(&self) -> Vec<&BotRecord> {
        self.bots.values().map(BotRunner::record).collect()
    }

    /// One bot, if it exists.
    #[must_use]
    pub fn info(&self, id: BotId) -> Option<&BotRecord> {
        self.bots.get(&id).map(BotRunner::record)
    }

    /// Counts and watched series.
    #[must_use]
    pub fn status(&self) -> EngineStatus {
        let mut status = EngineStatus {
            total: self.bots.len(),
            running: 0,
            paused: 0,
            halted: 0,
            stopped: 0,
            created: 0,
            series: self
                .bars
                .closed_counts()
                .into_iter()
                .map(|(symbol, timeframe, bars)| SeriesStatus {
                    symbol,
                    timeframe,
                    bars,
                })
                .collect(),
        };
        for runner in self.bots.values() {
            match runner.state() {
                BotState::Running => status.running += 1,
                BotState::Paused => status.paused += 1,
                BotState::Halted => status.halted += 1,
                BotState::Stopped => status.stopped += 1,
                BotState::Created => status.created += 1,
            }
        }
        status
    }

    /// Anchors the bar builder's start time so any mid-bucket startup bar is
    /// flagged `partial` (`T-05` / `B-65`).
    pub fn set_started_at(&mut self, started_at: Timestamp) {
        self.bars.set_started_at(started_at);
    }

    /// Folds a mark into every series on `symbol`; see [`MarkBarBuilder`].
    pub fn observe_mark(&mut self, symbol: &str, price: Price, now: Timestamp) -> Vec<BarClose> {
        self.bars.observe(symbol, price, now)
    }

    /// Folds a trade into every series on `symbol`, with its volume; see
    /// [`MarkBarBuilder`].
    pub fn observe_trade(
        &mut self,
        symbol: &str,
        price: Price,
        qty: Qty,
        now: Timestamp,
    ) -> Vec<BarClose> {
        self.bars.observe_trade(symbol, price, qty, now)
    }

    /// Places the stop of every bot position that lacks one, and returns what it
    /// did for each; see [`protect`](crate::execution::protect).
    pub fn protect(
        &mut self,
        oms: &mut OmsService,
        now: Timestamp,
    ) -> Vec<(BotId, Result<OrderId, String>)> {
        self.bots
            .iter_mut()
            .filter_map(|(id, runner)| {
                let placed = protect(oms, runner, now).map_err(|error| error.to_string());
                placed.transpose().map(|placed| (*id, placed))
            })
            .collect()
    }

    /// Whether any running bot still lacks bars from before it started or
    /// resumed, or from a gap since, on whatever series.
    #[must_use]
    pub fn needs_history(&self) -> bool {
        self.bots.values().any(|runner| self.lacks_bars(runner))
    }

    fn lacks_bars(&self, runner: &BotRunner) -> bool {
        let spec = runner.spec();
        runner.needs_history(self.bars.forming_open(&spec.symbol, spec.timeframe))
    }

    /// The series whose running bots lack bars from before they started or
    /// resumed, or from a gap since, once a price has started a bar there.
    ///
    /// Waiting for that bar is what makes the past and the live bars meet: the
    /// past ends exactly where it opens.
    #[must_use]
    pub fn unfilled(&self) -> Vec<UnfilledSeries> {
        let mut wanted: BTreeMap<(&str, Timeframe), usize> = BTreeMap::new();
        for runner in self.bots.values().filter(|runner| self.lacks_bars(runner)) {
            let spec = runner.spec();
            let bars = wanted.entry((&spec.symbol, spec.timeframe)).or_default();
            *bars = spec.window_bars.max(*bars);
        }
        wanted
            .into_iter()
            .filter_map(|((symbol, timeframe), bars)| {
                Some(UnfilledSeries {
                    symbol: symbol.to_owned(),
                    timeframe,
                    bars,
                    until: self.bars.forming_open(symbol, timeframe)?,
                })
            })
            .collect()
    }

    /// Gives the bots that `series` was asked for the closed bars before it, and
    /// returns how many bars each of them now holds.
    ///
    /// No bar of `history` is evaluated, and one that opens at or after
    /// [`UnfilledSeries::until`] is left out. A bot that meanwhile missed a live
    /// bar is not in the answer; [`unfilled`](Self::unfilled) names its series
    /// again.
    ///
    /// # Errors
    ///
    /// Returns [`WarmUpError`] when `history` is not oldest first.
    pub fn fill(
        &mut self,
        series: &UnfilledSeries,
        history: &[Candle],
    ) -> Result<Vec<(BotId, usize)>, WarmUpError> {
        let forming = self.bars.forming_open(&series.symbol, series.timeframe);
        let mut filled = Vec::new();
        for (id, runner) in &mut self.bots {
            if runner.spec().symbol == series.symbol
                && runner.spec().timeframe == series.timeframe
                && runner.needs_history(forming)
                && runner.fill(history, series.until, forming)?
            {
                filled.push((*id, runner.window().len()));
            }
        }
        Ok(filled)
    }

    /// Closes every bar whose bucket ended, with no new mark; see
    /// [`MarkBarBuilder`].
    pub fn close_due(&mut self, now: Timestamp) -> Vec<BarClose> {
        self.bars.close_due(now)
    }

    /// Evaluates every running bot on `bar` and routes its decision. A bar that
    /// [closed late](closed_late) only goes into the windows.
    ///
    /// A bot whose bridge fails (not a risk block: those are outcomes) is
    /// halted with the error as its reason and appears in the result with the
    /// error, so the caller can log it once instead of once per bar.
    pub fn on_bar(
        &mut self,
        bar: &BarClose,
        oms: &mut OmsService,
        now: Timestamp,
    ) -> Vec<BotOutcome> {
        if bar.partial {
            // A partial first bar missed early trades in its bucket (T-05 / B-65):
            // do not evaluate strategies or pollute bot windows; the venue candle
            // backfill will supply the complete bar once the next bucket opens.
            return Vec::new();
        }
        let ids: Vec<BotId> = self
            .bots
            .values()
            .filter(|runner| {
                runner.state() == BotState::Running
                    && runner.spec().symbol == bar.symbol
                    && runner.spec().timeframe == bar.timeframe
            })
            .map(|runner| runner.spec().id)
            .collect();
        let late = closed_late(bar, now);
        let mut outcomes = Vec::new();
        for id in ids {
            let Some(runner) = self.bots.get_mut(&id) else {
                continue;
            };
            if late {
                runner.keep(bar.candle);
                continue;
            }
            let Some(decision) = runner.on_bar(bar) else {
                continue;
            };
            if let Some(arena) = self.shadows.get_mut(&id) {
                observe_shadow(arena, runner, bar, &decision, oms);
            }
            let executed = execute(oms, runner, &decision, now).map_err(|error| error.to_string());
            match &executed {
                Ok(Executed::Submitted { .. }) if decision.signal == StrategySignal::Buy => {
                    runner.entered(decision.atr);
                }
                Ok(_) => {}
                Err(error) => {
                    let reason = format!("execution failed: {error}");
                    let _ = runner.apply(&BotControl::Halt { reason });
                    if let Some(arena) = self.shadows.get_mut(&id) {
                        arena.interrupt();
                    }
                }
            }
            outcomes.push(BotOutcome {
                bot: id,
                decision,
                executed,
            });
        }
        outcomes
    }

    /// The persisted view of every bot.
    #[must_use]
    pub fn snapshot(&self) -> Vec<PersistedBot> {
        self.list().into_iter().map(PersistedBot::from).collect()
    }

    /// The [`snapshot`](Self::snapshot) as [`create`](Self::create) would leave
    /// it. Nothing changes here.
    ///
    /// # Errors
    ///
    /// The ones of [`create`](Self::create): after an `Ok` it accepts `spec`.
    pub fn after_create(&self, spec: &BotSpec) -> Result<Vec<PersistedBot>, EngineError> {
        if self.bots.contains_key(&spec.id) {
            return Err(EngineError::DuplicateBot { id: spec.id });
        }
        let record = BotRecord::new(spec.clone())?;
        ShadowArena::new(spec)?;
        let mut bots = self.snapshot();
        bots.push(PersistedBot::from(&record));
        Ok(bots)
    }

    /// The [`snapshot`](Self::snapshot) as [`control`](Self::control) would
    /// leave it. Nothing changes here.
    ///
    /// # Errors
    ///
    /// The ones of [`control`](Self::control): after an `Ok` it accepts `control`.
    pub fn after(&self, id: BotId, control: &BotControl) -> Result<Vec<PersistedBot>, EngineError> {
        let mut changed = self.info(id).ok_or(EngineError::UnknownBot { id })?.clone();
        changed.apply(control)?;
        let records = self.list().into_iter();
        Ok(records
            .map(|record| {
                PersistedBot::from(if record.spec().id == id {
                    &changed
                } else {
                    record
                })
            })
            .collect())
    }

    /// The [`snapshot`](Self::snapshot) as [`control_all`](Self::control_all)
    /// would leave it. Nothing changes here.
    #[must_use]
    pub fn after_all(&self, control: &BotControl) -> Vec<PersistedBot> {
        let records = self.list().into_iter().cloned();
        records
            .map(|mut record| {
                // A bot that refuses the control stays as it is.
                let _ = record.apply(control);
                PersistedBot::from(&record)
            })
            .collect()
    }
}

/// Provide a read-only snapshot to the arena before executing this bar's live signal.
fn observe_shadow(
    arena: &mut ShadowArena,
    runner: &BotRunner,
    bar: &BarClose,
    decision: &BotDecision,
    oms: &OmsService,
) {
    let spec = runner.spec();
    let Some(instrument) = oms.instrument(&spec.symbol) else {
        return;
    };
    let Some(instrument_spec) = oms.projection().specs().get(&spec.symbol) else {
        return;
    };
    let book = BookId::Bot(spec.id);
    observe_paper_fills(arena, oms, book);
    arena.observe(
        spec,
        Market {
            instrument,
            multiplier: instrument_spec.multiplier,
        },
        runner.window(),
        decision,
        paper_pnl_at_close(oms, book, bar),
    );
}

/// An already newer ledger mark must not be compared against this bar's close.
fn paper_pnl_at_close(
    oms: &OmsService,
    book: BookId,
    bar: &BarClose,
) -> Option<rust_decimal::Decimal> {
    let closed_at = bar_closed_at(bar)?;
    let projection = oms.projection();
    let account = projection.account(oms.account())?;
    let incompatible_mark = account.book(book).is_some_and(|book| {
        book.positions.keys().any(|symbol| {
            account.marks.get(symbol).is_none_or(|mark| {
                mark.observed_at > closed_at
                    || (*symbol == bar.symbol && mark.price != bar.candle.close)
            })
        })
    });
    if incompatible_mark {
        return None;
    }
    let value = projection.book_valuation(oms.account(), book).ok()?;
    value.equity.checked_sub(value.contributions)
}

/// Accumulate only newly committed fills for this arena's paper book.
fn observe_paper_fills(arena: &mut ShadowArena, oms: &OmsService, book: BookId) {
    let head = oms.projection().last_seq();
    let cursor = arena.paper_cursor.get_or_insert(head);
    if *cursor < head
        && let Ok(page) = oms.store().read_range(cursor.saturating_add(1), 512)
        && let Some(last) = page.last().map(|row| row.seq)
    {
        for row in page {
            let LedgerEvent::OrderFilled {
                book: fill_book,
                fill,
            } = row.entry.event
            else {
                continue;
            };
            if fill_book != book {
                continue;
            }
            let Some(order) = oms.order(fill.order_id) else {
                continue;
            };
            let Some(instrument) = oms.projection().specs().get(&fill.symbol) else {
                continue;
            };
            let factor = fill.qty.amount().checked_mul(instrument.multiplier);
            let actual = factor.and_then(|qty| qty.checked_mul(fill.fill_price.amount()));
            let reference = factor.and_then(|qty| qty.checked_mul(order.requested_price.amount()));
            if let Some((actual, reference)) = actual.zip(reference) {
                let _ = arena
                    .scoreboard
                    .live_slippage
                    .record(fill.side, actual, reference);
            }
        }
        *cursor = last;
    }
    arena.scoreboard.live_slippage_current = *cursor == head;
}
