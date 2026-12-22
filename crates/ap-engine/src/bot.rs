//! The guarded bot lifecycle.
//!
//! A bot has exactly five states and six controls, and the table below is the
//! whole contract. Everything a bot may do is conditional on [`BotState`]:
//! only `Running` may evaluate a bar, only a human `ClearHalt` may leave
//! `Halted`, and `Stopped` is terminal.
//!
//! ```text
//!              Start                Pause
//!   Created ─────────▶ Running ◀────────────▶ Paused
//!                        │  │  Resume             │
//!                        │  └─────────────────────┘
//!              Halt      │            Halt
//!                        ▼                     ▼
//!                     Halted ───ClearHalt───▶ Paused
//! ```
//!
//! `Stop` is allowed from every non-terminal state and ends in `Stopped`, from
//! which no control is accepted. A halted bot keeps the reason it was halted
//! (kill switch, risk gate, operator) for the rest of its life, so a resumed
//! bot can still say why it stopped trading.

use ap_core::BotId;
use ap_core::enums::Timeframe;
use ap_core::money::Qty;
use ap_strategy::StrategyId;
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::shadow_arena::{ShadowStrategy, validate_shadow_count};

/// Smallest window a bot may run with.
///
/// Two closed bars are the minimum a strategy can look at (a signal at index 1
/// with the previous bar behind it); the default is far larger.
pub const MIN_WINDOW_BARS: usize = 2;

/// Largest window a bot may request, in bars.
///
/// At roughly 48 bytes per bar this is about 2.4 MB per bot, which keeps five
/// bots inside the D-026 memory budget even on 1 m data.
pub const MAX_WINDOW_BARS: usize = 50_000;

/// Default closed-bar window for a new bot (D-076).
pub const DEFAULT_WINDOW_BARS: usize = 2_000;

/// How far a new bot's stop sits from its entry, in ATRs. The reference's and the
/// backtester's default.
pub const DEFAULT_STOP_ATR_MULT: Decimal = Decimal::TWO;

/// The stop distances a bot accepts, in ATRs.
pub const STOP_ATR_RANGE: (Decimal, Decimal) = (
    Decimal::from_parts(5, 0, 0, false, 1),
    Decimal::from_parts(20, 0, 0, false, 0),
);

/// The shares of its capital a bot may risk on one trade, in percent: the range
/// the backtester accepts.
pub const RISK_PCT_RANGE: (Decimal, Decimal) = (
    Decimal::from_parts(1, 0, 0, false, 1),
    Decimal::from_parts(5, 0, 0, false, 0),
);

/// How much a bot buys when it enters. An exit always sells all it holds.
///
/// The registry stores the fields of the chosen rule next to the spec's own, so
/// a `bots.json` from before there was a choice still loads: its `qty` is a fixed
/// size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BotSize {
    /// By risk: reaching the stop loses `risk_pct` percent of the bot's capital
    /// (AP-014).
    Risk {
        /// What the bot was given to trade with, in USD. Its results since are
        /// added to it.
        capital_usd: Decimal,
        /// Percent of the capital one trade may lose.
        risk_pct: Decimal,
    },
    /// The same quantity every time (D-078).
    Fixed {
        /// The quantity.
        qty: Qty,
    },
}

impl std::fmt::Display for BotSize {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fixed { qty } => write!(formatter, "qty {qty}"),
            Self::Risk {
                capital_usd,
                risk_pct,
            } => write!(formatter, "risk {risk_pct}% of ${capital_usd}"),
        }
    }
}

/// The operator-visible definition of a bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSpec {
    /// Identity of the bot, and the actor on every event it causes.
    pub id: BotId,
    /// Operator-facing label, for example `BTC trend`.
    pub name: String,
    /// Canonical symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Interval of the series the bot evaluates.
    pub timeframe: Timeframe,
    /// Strategy the bot runs.
    pub strategy: StrategyId,
    /// How much the bot buys when it enters.
    #[serde(flatten)]
    pub size: BotSize,
    /// How far the protective stop sits from the entry, in ATRs.
    #[serde(default = "default_stop_atr_mult")]
    pub stop_atr_mult: Decimal,
    /// Closed bars kept for evaluation (D-076).
    pub window_bars: usize,
    /// Read-only candidates evaluated on the same closed bars as this bot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadow: Vec<ShadowStrategy>,
}

/// The stop of a bot that was defined before bots had one.
const fn default_stop_atr_mult() -> Decimal {
    DEFAULT_STOP_ATR_MULT
}

impl BotSpec {
    /// Builds a spec with a fixed size, the default stop and the default window.
    #[must_use]
    pub fn new(
        id: BotId,
        name: impl Into<String>,
        symbol: impl Into<String>,
        timeframe: Timeframe,
        strategy: StrategyId,
        qty: Qty,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            symbol: symbol.into(),
            timeframe,
            strategy,
            size: BotSize::Fixed { qty },
            stop_atr_mult: DEFAULT_STOP_ATR_MULT,
            window_bars: DEFAULT_WINDOW_BARS,
            shadow: Vec::new(),
        }
    }

    /// Checks the spec before a bot is created.
    ///
    /// # Errors
    ///
    /// Returns [`SpecError`] when the name or symbol is empty, when the window is
    /// outside [`MIN_WINDOW_BARS`]..=[`MAX_WINDOW_BARS`], when the size is not
    /// positive, or when the risk or the stop is out of range.
    pub fn validate(&self) -> Result<(), SpecError> {
        validate_shadow_count(self.shadow.len())?;
        if self.name.trim().is_empty() {
            return Err(SpecError::EmptyLabel { field: "name" });
        }
        if self.symbol.trim().is_empty() {
            return Err(SpecError::EmptyLabel { field: "symbol" });
        }
        if self.window_bars < MIN_WINDOW_BARS {
            return Err(SpecError::WindowTooSmall {
                window_bars: self.window_bars,
                minimum: MIN_WINDOW_BARS,
            });
        }
        if self.window_bars > MAX_WINDOW_BARS {
            return Err(SpecError::WindowTooLarge {
                window_bars: self.window_bars,
                maximum: MAX_WINDOW_BARS,
            });
        }
        match self.size {
            BotSize::Fixed { qty } if !qty.is_positive() => return Err(SpecError::NonPositiveQty),
            BotSize::Fixed { .. } => {}
            BotSize::Risk {
                capital_usd,
                risk_pct,
            } => {
                if capital_usd <= Decimal::ZERO {
                    return Err(SpecError::NonPositiveCapital);
                }
                in_range("risk per trade (percent)", risk_pct, RISK_PCT_RANGE)?;
            }
        }
        in_range("stop distance (ATRs)", self.stop_atr_mult, STOP_ATR_RANGE)
    }
}

/// Refuses a `value` outside `range`.
fn in_range(
    field: &'static str,
    value: Decimal,
    range: (Decimal, Decimal),
) -> Result<(), SpecError> {
    let (minimum, maximum) = range;
    if (minimum..=maximum).contains(&value) {
        Ok(())
    } else {
        Err(SpecError::OutOfRange {
            field,
            value,
            minimum,
            maximum,
        })
    }
}

/// Why a spec was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpecError {
    /// The candidate list cannot be run.
    #[error("invalid shadow arena: {reason}")]
    InvalidShadow {
        /// Candidate validation detail.
        reason: String,
    },
    /// A required label was blank.
    #[error("{field} must not be empty")]
    EmptyLabel {
        /// The offending field.
        field: &'static str,
    },
    /// The window cannot hold enough bars to evaluate.
    #[error("window of {window_bars} bars is below the minimum of {minimum}")]
    WindowTooSmall {
        /// The requested window.
        window_bars: usize,
        /// The smallest accepted window.
        minimum: usize,
    },
    /// The window would exceed the memory bound.
    #[error("window of {window_bars} bars exceeds the maximum of {maximum}")]
    WindowTooLarge {
        /// The requested window.
        window_bars: usize,
        /// The largest accepted window.
        maximum: usize,
    },
    /// A bot that trades nothing would decide every bar and act on none.
    #[error("the order quantity must be positive")]
    NonPositiveQty,
    /// Sizing by risk needs something to risk.
    #[error("the bot's capital must be positive")]
    NonPositiveCapital,
    /// A setting is outside what the engine and the backtester accept.
    #[error("{field} is {value}; it must be from {minimum} to {maximum}")]
    OutOfRange {
        /// The offending setting.
        field: &'static str,
        /// What it was set to.
        value: Decimal,
        /// The smallest accepted value.
        minimum: Decimal,
        /// The largest accepted value.
        maximum: Decimal,
    },
}

/// Where a bot is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BotState {
    /// Defined but never started; it may be started or stopped.
    Created,
    /// Live: it evaluates every closed bar of its series.
    Running,
    /// Alive but not evaluating; it keeps its window and may resume.
    Paused,
    /// A kill switch or risk gate stopped it; only `ClearHalt` leaves this state.
    Halted,
    /// Terminal: no control is accepted.
    Stopped,
}

impl BotState {
    /// Whether a bot in this state may evaluate a closed bar.
    #[must_use]
    pub const fn can_evaluate(self) -> bool {
        matches!(self, Self::Running)
    }

    /// Whether no control can change this state.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped)
    }

    /// The wire spelling, for example `RUNNING`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "CREATED",
            Self::Running => "RUNNING",
            Self::Paused => "PAUSED",
            Self::Halted => "HALTED",
            Self::Stopped => "STOPPED",
        }
    }
}

impl std::fmt::Display for BotState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A control an operator or the risk gate sends to a bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "control", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BotControl {
    /// Begin trading on the next closed bar.
    Start,
    /// Stop evaluating, keep the window.
    Pause,
    /// Resume evaluating after a pause.
    Resume,
    /// Stop trading until a human clears the halt, remembering why.
    Halt {
        /// Why the bot was halted.
        reason: String,
    },
    /// A human has dealt with the halt; the bot is paused and may resume.
    ClearHalt,
    /// End the bot. Terminal.
    Stop,
}

impl BotControl {
    /// The wire spelling, for example `START`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Start => "START",
            Self::Pause => "PAUSE",
            Self::Resume => "RESUME",
            Self::Halt { .. } => "HALT",
            Self::ClearHalt => "CLEAR_HALT",
            Self::Stop => "STOP",
        }
    }

    /// The state every bot is in once this control was accepted.
    #[must_use]
    pub const fn target(&self) -> BotState {
        match self {
            Self::Start | Self::Resume => BotState::Running,
            Self::Pause | Self::ClearHalt => BotState::Paused,
            Self::Halt { .. } => BotState::Halted,
            Self::Stop => BotState::Stopped,
        }
    }

    /// Whether this control ends trading. The others lead to it.
    #[must_use]
    pub const fn stops_trading(&self) -> bool {
        matches!(self, Self::Pause | Self::Halt { .. } | Self::Stop)
    }
}

impl std::fmt::Display for BotControl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A control was refused by the lifecycle table.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("bot {bot} in state {state} refuses {control}")]
pub struct BotTransitionError {
    /// The bot that refused the control.
    pub bot: BotId,
    /// Its state when the control arrived.
    pub state: BotState,
    /// The refused control.
    pub control: BotControl,
}

/// A bot's definition plus its live lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRecord {
    spec: BotSpec,
    state: BotState,
    halt_reason: Option<String>,
    bars_seen: u64,
    last_bar_at: Option<Timestamp>,
}

impl BotRecord {
    /// Creates a bot in [`BotState::Created`].
    ///
    /// # Errors
    ///
    /// Returns [`SpecError`] when the spec is invalid; see [`BotSpec::validate`].
    pub fn new(spec: BotSpec) -> Result<Self, SpecError> {
        spec.validate()?;
        Ok(Self {
            spec,
            state: BotState::Created,
            halt_reason: None,
            bars_seen: 0,
            last_bar_at: None,
        })
    }

    /// Rehydrates a persisted record.
    ///
    /// The state is restored as-is rather than replayed through the lifecycle
    /// table: a persisted `Halted` bot keeps its halt reason, and a `Stopped`
    /// one stays terminal. The spec is validated here, so a record written by
    /// an older build with an out-of-range window is refused instead of
    /// entering the engine.
    ///
    /// # Errors
    ///
    /// Returns [`SpecError`] when the spec no longer validates.
    pub fn restore(
        spec: BotSpec,
        state: BotState,
        halt_reason: Option<String>,
    ) -> Result<Self, SpecError> {
        spec.validate()?;
        Ok(Self {
            spec,
            state,
            halt_reason,
            bars_seen: 0,
            last_bar_at: None,
        })
    }

    /// Counts one evaluated closed bar and remembers its open time.
    pub(crate) fn record_bar(&mut self, at: Timestamp) {
        self.bars_seen = self.bars_seen.saturating_add(1);
        self.last_bar_at = Some(at);
    }

    /// How many closed bars the bot has evaluated since it was created.
    #[must_use]
    pub const fn bars_seen(&self) -> u64 {
        self.bars_seen
    }

    /// The open time of the last bar it evaluated, if any.
    #[must_use]
    pub const fn last_bar_at(&self) -> Option<Timestamp> {
        self.last_bar_at
    }

    /// The bot's definition.
    #[must_use]
    pub fn spec(&self) -> &BotSpec {
        &self.spec
    }

    /// The bot's lifecycle state.
    #[must_use]
    pub const fn state(&self) -> BotState {
        self.state
    }

    /// Why the bot was halted, if it ever was.
    ///
    /// The reason survives `ClearHalt` and `Stop`: a bot never forgets why it
    /// stopped trading.
    #[must_use]
    pub fn halt_reason(&self) -> Option<&str> {
        self.halt_reason.as_deref()
    }

    /// Applies one control and returns the new state.
    ///
    /// # Errors
    ///
    /// Returns [`BotTransitionError`] when the table has no edge for
    /// `(state, control)`. A refused control never changes the state.
    pub fn apply(&mut self, control: &BotControl) -> Result<BotState, BotTransitionError> {
        let next = match (self.state, control) {
            (BotState::Created, BotControl::Start) | (BotState::Paused, BotControl::Resume) => {
                Some(BotState::Running)
            }
            (BotState::Running, BotControl::Pause) | (BotState::Halted, BotControl::ClearHalt) => {
                Some(BotState::Paused)
            }
            (
                BotState::Created | BotState::Running | BotState::Paused | BotState::Halted,
                BotControl::Stop,
            ) => Some(BotState::Stopped),
            (BotState::Running | BotState::Paused, BotControl::Halt { .. }) => {
                Some(BotState::Halted)
            }
            _ => None,
        };
        let Some(next) = next else {
            return Err(BotTransitionError {
                bot: self.spec.id,
                state: self.state,
                control: control.clone(),
            });
        };
        if let BotControl::Halt { reason } = control {
            self.halt_reason = Some(reason.clone());
        }
        self.state = next;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    fn record() -> Result<BotRecord, Box<dyn std::error::Error>> {
        Ok(BotRecord::new(BotSpec::new(
            BotId::from_parts(1, 9)?,
            "BTC trend",
            "BTC/USD",
            Timeframe::H1,
            StrategyId::from_str("ema_crossover")?,
            "0.01".parse()?,
        ))?)
    }

    fn in_state(state: BotState) -> Result<BotRecord, Box<dyn std::error::Error>> {
        let mut record = record()?;
        for control in match state {
            BotState::Created => vec![],
            BotState::Running => vec![BotControl::Start],
            BotState::Paused => vec![BotControl::Start, BotControl::Pause],
            BotState::Halted => vec![
                BotControl::Start,
                BotControl::Halt {
                    reason: "kill switch".to_owned(),
                },
            ],
            BotState::Stopped => vec![BotControl::Stop],
        } {
            record.apply(&control)?;
        }
        assert_eq!(record.state(), state);
        Ok(record)
    }

    const STATES: [BotState; 5] = [
        BotState::Created,
        BotState::Running,
        BotState::Paused,
        BotState::Halted,
        BotState::Stopped,
    ];

    const CONTROLS: [BotControl; 6] = [
        BotControl::Start,
        BotControl::Pause,
        BotControl::Resume,
        BotControl::Halt {
            reason: String::new(),
        },
        BotControl::ClearHalt,
        BotControl::Stop,
    ];

    /// The whole contract, cell by cell: the target state, or `None` for a refusal.
    const TABLE: [[Option<BotState>; 6]; 5] = [
        // Start, Pause, Resume, Halt, ClearHalt, Stop
        [
            Some(BotState::Running),
            None,
            None,
            None,
            None,
            Some(BotState::Stopped),
        ],
        [
            None,
            Some(BotState::Paused),
            None,
            Some(BotState::Halted),
            None,
            Some(BotState::Stopped),
        ],
        [
            None,
            None,
            Some(BotState::Running),
            Some(BotState::Halted),
            None,
            Some(BotState::Stopped),
        ],
        [
            None,
            None,
            None,
            None,
            Some(BotState::Paused),
            Some(BotState::Stopped),
        ],
        [None, None, None, None, None, None],
    ];

    #[test]
    fn the_transition_matrix_is_exhaustive() -> Result<(), Box<dyn std::error::Error>> {
        for (row, state) in STATES.iter().enumerate() {
            for (column, control) in CONTROLS.iter().enumerate() {
                let mut record = in_state(*state)?;
                let expected = TABLE[row][column];
                match record.apply(control) {
                    Ok(target) => {
                        assert_eq!(Some(target), expected, "{state} + {control}");
                        assert_eq!(record.state(), target);
                        assert_eq!(control.target(), target, "{state} + {control}");
                    }
                    Err(error) => {
                        assert_eq!(expected, None, "{state} + {control}");
                        assert_eq!(error.state, *state);
                        assert_eq!(error.control, *control);
                        assert_eq!(record.state(), *state, "a refusal must not move");
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_halt_remembers_its_reason_across_the_clear() -> Result<(), Box<dyn std::error::Error>> {
        let mut record = in_state(BotState::Running)?;
        assert_eq!(record.halt_reason(), None);
        record.apply(&BotControl::Halt {
            reason: "daily loss limit".to_owned(),
        })?;
        assert_eq!(record.halt_reason(), Some("daily loss limit"));
        record.apply(&BotControl::ClearHalt)?;
        assert_eq!(record.state(), BotState::Paused);
        assert_eq!(record.halt_reason(), Some("daily loss limit"));
        Ok(())
    }

    #[test]
    fn only_running_evaluates() {
        for state in STATES {
            assert_eq!(state.can_evaluate(), state == BotState::Running, "{state}");
        }
        assert!(BotState::Stopped.is_terminal());
    }

    #[test]
    fn an_invalid_spec_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let mut spec = record()?.spec().clone();
        spec.window_bars = MIN_WINDOW_BARS - 1;
        assert!(matches!(
            BotRecord::new(spec.clone()),
            Err(SpecError::WindowTooSmall { .. })
        ));
        spec.window_bars = MAX_WINDOW_BARS + 1;
        assert!(matches!(
            BotRecord::new(spec.clone()),
            Err(SpecError::WindowTooLarge { .. })
        ));
        spec.window_bars = DEFAULT_WINDOW_BARS;
        spec.name = "  ".to_owned();
        assert!(matches!(
            BotRecord::new(spec.clone()),
            Err(SpecError::EmptyLabel { field: "name" })
        ));
        spec.name = "BTC trend".to_owned();
        spec.size = BotSize::Fixed { qty: "0".parse()? };
        assert!(matches!(
            BotRecord::new(spec.clone()),
            Err(SpecError::NonPositiveQty)
        ));
        for (capital, risk, stop, accepted) in [
            ("5000", "1", "2", true),
            ("5000", "0.1", "0.5", true),
            ("5000", "5", "20", true),
            ("0", "1", "2", false),
            ("5000", "0.09", "2", false),
            ("5000", "5.1", "2", false),
            ("5000", "1", "0.4", false),
            ("5000", "1", "20.1", false),
        ] {
            spec.size = BotSize::Risk {
                capital_usd: capital.parse()?,
                risk_pct: risk.parse()?,
            };
            spec.stop_atr_mult = stop.parse()?;
            assert_eq!(
                spec.validate().is_ok(),
                accepted,
                "{capital} at {risk}% with a stop of {stop}: {:?}",
                spec.validate()
            );
        }
        Ok(())
    }

    #[test]
    fn a_registry_from_before_sizing_still_loads() -> Result<(), Box<dyn std::error::Error>> {
        // A spec exactly as the first daemon wrote it into `bots.json`.
        let old = r#"{"id":"01KC5XKJ0000000000000000G7","name":"BTC trend",
            "symbol":"BTC/USD","timeframe":"1m","strategy":"ema_crossover",
            "qty":"0.01","window_bars":2000}"#;
        let spec: BotSpec = serde_json::from_str(old)?;
        assert_eq!(
            spec.size,
            BotSize::Fixed {
                qty: "0.01".parse()?
            }
        );
        assert_eq!(spec.stop_atr_mult, DEFAULT_STOP_ATR_MULT, "it gets a stop");

        for size in [
            spec.size,
            BotSize::Risk {
                capital_usd: "5000".parse()?,
                risk_pct: "0.5".parse()?,
            },
        ] {
            let spec = BotSpec {
                size,
                ..spec.clone()
            };
            let written = serde_json::to_string(&spec)?;
            assert_eq!(
                serde_json::from_str::<BotSpec>(&written)?,
                spec,
                "{written}"
            );
        }
        Ok(())
    }
}
