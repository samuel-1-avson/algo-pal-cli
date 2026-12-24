//! Read-only strategy comparisons on the paper bot's closed-bar window.
//!
//! The arena accepts market data and numeric observations from the paper bot.
//! Its state is a simulation and its output is a scoreboard. The runner has
//! no order submission capability, venue, ledger, or OMS handle.

use std::collections::BTreeSet;

use ap_core::enums::OrderSide;
use ap_core::money::{Currency, MAX_PRICE_SCALE, Money, Price, Qty};
use ap_core::types::{Candle, Instrument};
use ap_oms::{ASSUMED_SLIPPAGE_BPS, DEFAULT_STARTING_CASH_USD, FeeSchedule, Liquidity};
use ap_strategy::{
    IndicatorSnapshot, ParsedYamlStrategy, StrategyId, StrategySignal, evaluate_strategy_at_bar,
    evaluate_yaml_strategy_at_bar, parse_and_validate_yaml_strategy,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bot::{BotSize, BotSpec, SpecError};
use crate::event::BotDecision;
use crate::position::{self, Held};

const BPS_PER_UNIT: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// Candidate configuration saved with the paper bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ShadowStrategy {
    /// Built-in strategy ID.
    BuiltIn(StrategyId),
    /// A snapshot of a validated draft, so edits and promotion cannot change a running trial.
    Draft {
        /// Canonical `draft:<name>` reference.
        reference: String,
        /// Draft YAML loaded when the arena was configured.
        source: String,
    },
}

impl ShadowStrategy {
    fn name(&self) -> &str {
        match self {
            Self::BuiltIn(id) => id.as_str(),
            Self::Draft { reference, .. } => reference,
        }
    }
}

/// Allows an inactive arena or two to five candidates.
///
/// # Errors
///
/// Returns [`SpecError::InvalidShadow`] for any other count.
pub fn validate_shadow_count(count: usize) -> Result<(), SpecError> {
    if count == 0 || (2..=5).contains(&count) {
        Ok(())
    } else {
        Err(SpecError::InvalidShadow {
            reason: format!("expected zero or two to five candidates, got {count}"),
        })
    }
}

#[derive(Debug)]
enum Model {
    BuiltIn(StrategyId),
    Draft(Box<ParsedYamlStrategy>),
}

impl Model {
    fn evaluate(&self, candles: &[Candle], snapshot: &IndicatorSnapshot) -> StrategySignal {
        let index = candles.len() - 1;
        match self {
            Self::BuiltIn(id) => evaluate_strategy_at_bar(*id, candles, snapshot, index),
            Self::Draft(draft) => evaluate_yaml_strategy_at_bar(draft, candles, snapshot, index),
        }
    }
}

/// Aggregate execution cost relative to the fill's reference price.
#[derive(Debug, Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowSlippage {
    fills: u64,
    cost_usd: Decimal,
    reference_notional_usd: Decimal,
    average_bps: Option<Decimal>,
}

impl ShadowSlippage {
    pub(crate) fn record(
        &mut self,
        side: OrderSide,
        actual: Decimal,
        reference: Decimal,
    ) -> Option<()> {
        let difference = match side {
            OrderSide::Buy => actual.checked_sub(reference)?,
            OrderSide::Sell => reference.checked_sub(actual)?,
            _ => return None,
        };
        let cost_usd = self.cost_usd.checked_add(difference)?;
        let reference_notional_usd = self.reference_notional_usd.checked_add(reference)?;
        *self = Self {
            fills: self.fills.saturating_add(1),
            cost_usd,
            reference_notional_usd,
            average_bps: cost_usd
                .checked_div(reference_notional_usd)
                .and_then(|ratio| ratio.checked_mul(BPS_PER_UNIT)),
        };
        Some(())
    }
}

/// Latest closed-bar comparison, with exact decimal amounts in JSON.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowScoreboard {
    /// Last compared bar's open time, in Unix milliseconds.
    pub bar_time_ms: Option<i64>,
    /// Number of bars the live bot and the candidates evaluated together.
    pub bars_compared: u64,
    /// Comparison capital before the first arena bar.
    pub initial_equity_usd: Decimal,
    /// Comparison capital plus actual paper `PnL` since the first arena bar.
    pub live_equity_usd: Option<Decimal>,
    /// Actual paper costs relative to each order's requested price.
    pub live_slippage: ShadowSlippage,
    /// Whether the paper fill observations have reached the committed ledger head.
    pub live_slippage_current: bool,
    /// Modeled shadow slippage charged against the next open or stop reference.
    pub modeled_slippage_bps: i64,
    /// Modeled taker fee per fill.
    pub modeled_fee_bps: u32,
    /// The last signal from the paper bot.
    pub live_signal: Option<StrategySignal>,
    /// The candidates in configuration order.
    pub candidates: Vec<ShadowScore>,
}

/// One candidate's score against the paper bot.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowScore {
    /// Built-in ID or draft reference.
    pub strategy: String,
    /// Last closed-bar signal.
    pub signal: Option<StrategySignal>,
    /// Matches out of `barsCompared`, including matching holds.
    pub matching_signals: u64,
    /// Modeled account equity at the bar close.
    pub equity_usd: Option<Decimal>,
    /// Shadow minus paper equity in basis points of comparison capital.
    pub divergence_bps: Option<Decimal>,
    /// Execution costs from simulated fills.
    pub slippage: ShadowSlippage,
}

#[derive(Debug)]
struct Candidate {
    model: Model,
    account: Option<Account>,
}

#[derive(Debug, Default, Clone, Copy)]
struct Account {
    cash_change: Decimal,
    position: Option<Position>,
    pending_atr: Option<Decimal>,
    slippage: ShadowSlippage,
}

#[derive(Debug, Clone, Copy)]
struct Position {
    qty: Qty,
    stop: Option<Price>,
}

#[derive(Clone, Copy)]
pub(crate) struct Market<'a> {
    pub instrument: &'a Instrument,
    pub multiplier: Decimal,
}

impl Market<'_> {
    fn notional(self, price: Price, qty: Qty) -> Option<Decimal> {
        price
            .amount()
            .checked_mul(qty.amount())?
            .checked_mul(self.multiplier)
    }
}

impl Account {
    fn advance(
        &mut self,
        pending: Option<StrategySignal>,
        bar: Candle,
        market: Market<'_>,
        spec: &BotSpec,
    ) -> Option<Decimal> {
        if pending == Some(StrategySignal::Buy)
            && self.position.is_none()
            && let Some(qty) = position::entry_qty(
                market.instrument,
                spec,
                self.cash_change,
                bar.open,
                self.pending_atr,
            )
        {
            let fill = self.fill(market, OrderSide::Buy, bar.open, qty)?;
            let held = Held {
                qty: qty.amount(),
                entry: fill.amount(),
                changed_at: bar.time,
            };
            self.position = Some(Position {
                qty,
                stop: position::stop_trigger(
                    market.instrument,
                    &held,
                    self.pending_atr,
                    spec.stop_atr_mult,
                ),
            });
        }
        if let Some(position) = self.position {
            let exit = if pending == Some(StrategySignal::Sell) {
                Some(bar.open)
            } else {
                position
                    .stop
                    .filter(|stop| bar.low <= *stop)
                    .map(|stop| bar.open.min(stop))
            };
            if let Some(reference) = exit {
                self.fill(market, OrderSide::Sell, reference, position.qty)?;
                self.position = None;
            }
        }
        let market_value = match self.position {
            Some(position) => market.notional(bar.close, position.qty)?,
            None => Decimal::ZERO,
        };
        self.cash_change.checked_add(market_value)
    }

    fn fill(
        &mut self,
        market: Market<'_>,
        side: OrderSide,
        reference: Price,
        qty: Qty,
    ) -> Option<Price> {
        let change = reference
            .amount()
            .checked_mul(Decimal::new(ASSUMED_SLIPPAGE_BPS, 4))?;
        let (price, owner) = match side {
            OrderSide::Buy => (reference.amount().checked_add(change)?, OrderSide::Sell),
            OrderSide::Sell => (reference.amount().checked_sub(change)?, OrderSide::Buy),
            _ => return None,
        };
        let price = Price::new(price.round_dp(MAX_PRICE_SCALE)).ok()?;
        let price = market.instrument.passive_tick(owner, price)?;
        let notional = market.notional(price, qty)?;
        let fee = FeeSchedule::DEFAULT
            .fee(Money::new(notional, Currency::Usd).ok()?, Liquidity::Taker)
            .ok()?
            .amount();
        let cash = match side {
            OrderSide::Buy => self.cash_change.checked_sub(notional)?,
            OrderSide::Sell => self.cash_change.checked_add(notional)?,
            _ => return None,
        };
        self.cash_change = cash.checked_sub(fee)?;
        self.slippage
            .record(side, notional, market.notional(reference, qty)?)?;
        Some(price)
    }
}

#[derive(Debug)]
pub(crate) struct ShadowArena {
    candidates: Vec<Candidate>,
    pub scoreboard: ShadowScoreboard,
    paper_baseline: Option<Decimal>,
    pub paper_cursor: Option<u64>,
    previous_bar: Option<Timestamp>,
}

impl ShadowArena {
    pub fn new(spec: &BotSpec) -> Result<Option<Self>, SpecError> {
        if spec.shadow.is_empty() {
            return Ok(None);
        }
        let initial_equity_usd = match spec.size {
            BotSize::Fixed { .. } => DEFAULT_STARTING_CASH_USD,
            BotSize::Risk { capital_usd, .. } => capital_usd,
        };
        let mut names = BTreeSet::new();
        let mut candidates = Vec::with_capacity(spec.shadow.len());
        let mut scores = Vec::with_capacity(spec.shadow.len());
        for candidate in &spec.shadow {
            let name = candidate.name();
            if !names.insert(name) {
                return Err(SpecError::InvalidShadow {
                    reason: format!("duplicate candidate {name}"),
                });
            }
            let model = match candidate {
                ShadowStrategy::BuiltIn(id) => Model::BuiltIn(*id),
                ShadowStrategy::Draft { source, .. } => {
                    let parsed = parse_and_validate_yaml_strategy(source);
                    let draft = parsed.strategy.ok_or_else(|| SpecError::InvalidShadow {
                        reason: format!("{name} is invalid: {}", parsed.errors.join(", ")),
                    })?;
                    Model::Draft(Box::new(draft))
                }
            };
            candidates.push(Candidate {
                model,
                account: Some(Account::default()),
            });
            scores.push(ShadowScore {
                strategy: name.to_owned(),
                signal: None,
                matching_signals: 0,
                equity_usd: None,
                divergence_bps: None,
                slippage: ShadowSlippage::default(),
            });
        }
        Ok(Some(Self {
            candidates,
            scoreboard: ShadowScoreboard {
                bar_time_ms: None,
                bars_compared: 0,
                initial_equity_usd,
                live_equity_usd: None,
                live_slippage: ShadowSlippage::default(),
                live_slippage_current: true,
                modeled_slippage_bps: ASSUMED_SLIPPAGE_BPS,
                modeled_fee_bps: FeeSchedule::DEFAULT.bps(Liquidity::Taker),
                live_signal: None,
                candidates: scores,
            },
            paper_baseline: None,
            paper_cursor: None,
            previous_bar: None,
        }))
    }

    /// Discard the pending signal after a lifecycle interruption.
    pub fn interrupt(&mut self) {
        self.previous_bar = None;
    }

    pub fn observe(
        &mut self,
        spec: &BotSpec,
        market: Market<'_>,
        candles: &[Candle],
        decision: &BotDecision,
        paper_pnl: Option<Decimal>,
    ) {
        let Some(&bar) = candles.last() else { return };
        let next_bar = self
            .previous_bar
            .zip(crate::bars::bar_millis(spec.timeframe))
            .is_some_and(|(last, width)| {
                bar.time.as_millisecond().checked_sub(last.as_millisecond()) == Some(width)
            });
        self.previous_bar = Some(bar.time);
        let board = &mut self.scoreboard;
        board.bar_time_ms = Some(bar.time.as_millisecond());
        board.bars_compared = board.bars_compared.saturating_add(1);
        board.live_signal = Some(decision.signal);
        let initial = board.initial_equity_usd;
        board.live_equity_usd = paper_pnl.and_then(|pnl| {
            pnl.checked_sub(*self.paper_baseline.get_or_insert(pnl))?
                .checked_add(initial)
        });
        let snapshot = IndicatorSnapshot::from_candles(candles);
        for (candidate, score) in self.candidates.iter_mut().zip(&mut board.candidates) {
            let signal = candidate.model.evaluate(candles, &snapshot);
            let pending = if next_bar { score.signal } else { None };
            score.signal = Some(signal);
            score.matching_signals = score
                .matching_signals
                .saturating_add(u64::from(signal == decision.signal));
            score.equity_usd = candidate.account.and_then(|mut account| {
                let pnl = account.advance(pending, bar, market, spec)?;
                let equity = initial.checked_add(pnl)?;
                account.pending_atr = decision.atr;
                score.slippage = account.slippage;
                candidate.account = Some(account);
                Some(equity)
            });
            if score.equity_usd.is_none() {
                candidate.account = None;
            }
            score.divergence_bps =
                score
                    .equity_usd
                    .zip(board.live_equity_usd)
                    .and_then(|(shadow, live)| {
                        shadow
                            .checked_sub(live)?
                            .checked_div(initial)?
                            .checked_mul(BPS_PER_UNIT)
                    });
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ap_core::{BotId, enums::Timeframe, instruments::InstrumentRegistry};

    use super::*;

    #[test]
    fn shadow_arena_uses_the_next_open_and_expires_signals_across_a_gap() {
        let registry = InstrumentRegistry::load().unwrap();
        let market = Market {
            instrument: registry.get("BTC/USD").unwrap(),
            multiplier: Decimal::ONE,
        };
        let bot = BotId::from_timestamp(Timestamp::UNIX_EPOCH, 1).unwrap();
        let mut spec = BotSpec::new(
            bot,
            "test",
            "BTC/USD",
            Timeframe::M1,
            StrategyId::EmaCrossover,
            "1".parse().unwrap(),
        );
        spec.shadow = vec![ShadowStrategy::Draft {
            reference: "draft:falling".to_owned(),
            source: "name: Falling\nentry:\n  conditions:\n    - rsi_14 < 90\nexit:\n  conditions:\n    - rsi_14 > 99\n".to_owned(),
        }, ShadowStrategy::BuiltIn(StrategyId::EmaCrossover)];
        let mut arena = ShadowArena::new(&spec).unwrap().unwrap();
        let candle = |minute, open: i64, close: i64| Candle {
            time: Timestamp::from_millisecond(minute * 60_000).unwrap(),
            open: Price::new(open.into()).unwrap(),
            high: Price::new(open.max(close).into()).unwrap(),
            low: Price::new(open.min(close).into()).unwrap(),
            close: Price::new(close.into()).unwrap(),
            volume: "1".parse().unwrap(),
            trades: Some(1),
        };
        let mut candles = (0..40)
            .map(|i| candle(i, 10_050 - i, 10_050 - i))
            .collect::<Vec<_>>();
        let mut decision = BotDecision {
            bot,
            strategy: spec.strategy,
            symbol: spec.symbol.clone(),
            timeframe: spec.timeframe,
            bar_time: candles[39].time,
            close: candles[39].close,
            signal: StrategySignal::Hold,
            atr: Some(Decimal::from(1_000)),
        };
        arena.observe(&spec, market, &candles, &decision, Some(Decimal::ZERO));
        assert_eq!(
            arena.scoreboard.candidates[0].signal,
            Some(StrategySignal::Buy)
        );
        assert_eq!(arena.scoreboard.candidates[0].slippage.fills, 0);

        for (minute, open, close) in [(41, 10_010, 10_010), (42, 10_000, 10_200)] {
            let bar = candle(minute, open, close);
            decision.bar_time = bar.time;
            decision.close = bar.close;
            candles.push(bar);
            arena.observe(&spec, market, &candles, &decision, Some(Decimal::ZERO));
            assert_eq!(
                arena.scoreboard.candidates[0].slippage.fills,
                u64::from(minute == 42)
            );
        }
        let score = &arena.scoreboard.candidates[0];
        assert_eq!(score.slippage.reference_notional_usd, Decimal::from(10_000));
        assert_eq!(score.slippage.cost_usd, Decimal::from(3));
        assert_eq!(score.equity_usd, Some("100192.9988".parse().unwrap()));
    }

    /// The tools `strategy_validate` and `strategy_explain` of the MCP server tell a
    /// language model that `risk` in the text of a strategy has no effect. Whoever gives
    /// it one has to change these words too (`crates/ap-mcp/src/strategy_text.rs`).
    #[test]
    fn a_trial_takes_size_and_stop_from_the_bot_and_not_from_the_text() {
        let registry = InstrumentRegistry::load().unwrap();
        let market = Market {
            instrument: registry.get("BTC/USD").unwrap(),
            multiplier: Decimal::ONE,
        };
        let bot = BotId::from_timestamp(Timestamp::UNIX_EPOCH, 1).unwrap();
        let mut spec = BotSpec::new(
            bot,
            "test",
            "BTC/USD",
            Timeframe::M1,
            StrategyId::EmaCrossover,
            "1".parse().unwrap(),
        );
        let draft = |name: &str, risk: &str| ShadowStrategy::Draft {
            reference: format!("draft:{name}"),
            source: format!(
                "name: {name}\nentry:\n  conditions: [rsi_14 < 90]\nexit:\n  conditions: [rsi_14 > 99]\n{risk}"
            ),
        };
        spec.shadow = vec![
            draft("plain", ""),
            draft(
                "careful",
                "risk:\n  risk_per_trade_percent: 0.1\n  stop_loss_atr_multiplier: 0.5\n  \
                 take_profit_rr: 0.8\n  trailing_stop_atr_multiplier: 0.8\n  cooldown_bars: 12\n",
            ),
        ];
        let mut arena = ShadowArena::new(&spec).unwrap().unwrap();
        let mut candles = Vec::new();
        // Down, with a rise in between, so that a stop or a target of the text would act.
        for minute in 0..80_i64 {
            let price = Price::new((10_050 - minute + 40 * (minute % 7)).into()).unwrap();
            candles.push(Candle {
                time: Timestamp::from_millisecond(minute * 60_000).unwrap(),
                open: price,
                high: price,
                low: price,
                close: price,
                volume: "1".parse().unwrap(),
                trades: Some(1),
            });
            let decision = BotDecision {
                bot,
                strategy: spec.strategy,
                symbol: spec.symbol.clone(),
                timeframe: spec.timeframe,
                bar_time: candles[candles.len() - 1].time,
                close: price,
                signal: StrategySignal::Hold,
                atr: Some(Decimal::TEN),
            };
            arena.observe(&spec, market, &candles, &decision, Some(Decimal::ZERO));
        }
        let scores = &arena.scoreboard.candidates;
        let (plain, careful) = (&scores[0], &scores[1]);
        assert!(
            plain.slippage.fills > 0,
            "a trial that trades nothing says nothing"
        );
        assert_eq!(plain.slippage.fills, careful.slippage.fills);
        assert_eq!(plain.equity_usd, careful.equity_usd);
        assert_eq!(plain.signal, careful.signal);
    }
}
