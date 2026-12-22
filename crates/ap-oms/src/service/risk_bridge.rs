//! The bridge to `ap-risk`: the effective policy, the evaluation context, the
//! portfolio the evaluator reads, and the worst-case risk price.

use ap_core::enums::{Actor, OperationalMode, OrderSide, OrderType};
use ap_core::ledger::{BookId, Budget, BudgetSubject};
use ap_core::money::{MAX_PRICE_SCALE, Money, Price, Qty};
use ap_core::types::{
    Instrument, MarketQuote, PortfolioState, Position, RiskEvaluation, RiskPolicy,
};
use ap_risk::budget::{BudgetContext, BudgetUsage};
use ap_risk::day_roll::trading_day;
use ap_risk::{
    BlackoutStatus, EvalContext, PreTradeRequest, RequestedMode, compat_window_minutes,
    evaluate_corrected, evaluate_corrected_with_budget,
};
use ap_store::projection::{OrderPhase, ProjectionError};

use jiff::Timestamp;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

use super::commit::bot_of;
use super::error::OmsError;
use super::quote::BlackoutError;
use super::{OmsService, PreviewRequest};

impl OmsService {
    /// The effective policy: the ledger's policy if one was set, otherwise the
    /// one passed to [`open`](Self::open), with the account's kill switch
    /// layered on top (D-049 (5)). This is what every order is checked against.
    ///
    /// # Errors
    ///
    /// [`OmsError::AccountNotOpen`] when the ledger lost its account.
    pub fn effective_policy(&self) -> Result<RiskPolicy, OmsError> {
        let account = self.account_state()?;
        let mut policy = account
            .risk_policy
            .clone()
            .unwrap_or_else(|| self.policy.clone());
        if let Some(level) = account.kill_switch {
            policy.kill_switch_level = Some(level);
        }
        Ok(policy)
    }

    /// Why the blackout window in force cannot be checked at `now`, or `None`
    /// when it is off or its calendar answers. Orders that add risk are refused
    /// while there is a reason.
    ///
    /// # Errors
    ///
    /// [`OmsError::AccountNotOpen`] when the ledger lost its account.
    pub fn blackout_problem(&self, now: Timestamp) -> Result<Option<BlackoutError>, OmsError> {
        let on = self.effective_policy()?.blackout_window_enabled;
        Ok(on.then(|| self.blackout.events(now).err()).flatten())
    }

    /// The blackout-aware evaluation context for `policy` at `now`.
    ///
    /// A calendar that does not answer refuses the order here, unless it
    /// `only_closes`. A blackout never holds such an order back, whatever the
    /// calendar says, so a missing one may not either: a halt, a stop and a
    /// flatten would leave the position open (F03). The evaluator still judges
    /// it, and refuses it when it turns out to add risk after all.
    pub(super) fn eval_context(
        &self,
        policy: &RiskPolicy,
        now: Timestamp,
        only_closes: bool,
    ) -> Result<EvalContext, OmsError> {
        // The calendar is consulted only while the window is on: an unset
        // calendar must not refuse orders the policy does not blackout-check.
        if !policy.blackout_window_enabled {
            return Ok(EvalContext::for_policy(policy, now, []));
        }
        match self.blackout.events(now) {
            Ok(events) => Ok(EvalContext::for_policy(policy, now, events.iter())),
            Err(source) if only_closes => {
                let window = compat_window_minutes(policy);
                let status = BlackoutStatus::unknown(window, source.to_string());
                Ok(EvalContext::new(now, status))
            }
            Err(source) => Err(OmsError::Blackout { source }),
        }
    }

    /// Runs the pre-trade evaluator with the subject's budget when one exists,
    /// as if every order already working had filled in the worst way (AP-003).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn evaluate_risk(
        &self,
        request: &PreviewRequest,
        instrument: &Instrument,
        quote: &MarketQuote,
        portfolio: &PortfolioState,
        policy: &RiskPolicy,
        context: &EvalContext,
        actor: Actor,
    ) -> Result<RiskEvaluation, OmsError> {
        let order_price = worst_price(
            request.order_type,
            request.limit_price,
            request.stop_price,
            request.trailing.map(|trailing| trailing.distance_bps),
            request.side,
            quote,
        )?;
        // The caps value a position at the market. A stop fills in a market that
        // has moved to its trigger, so for a buy stop that is the market to
        // value it in.
        let fires_higher = matches!(
            request.order_type,
            OrderType::StopLoss | OrderType::StopLimit
        ) && request.side == OrderSide::Buy
            && quote.price.is_some_and(|price| order_price > price);
        let moved = fires_higher.then(|| MarketQuote {
            price: Some(order_price),
            ..quote.clone()
        });
        let valued_at = moved.as_ref().unwrap_or(quote);
        // P0-2: the book that would take the risk answers whether the order
        // reduces; never the account-wide net, which lets one book's position
        // buy cover for another's.
        let book_position_qty = self.closable_position(request)?;
        let limits = self.budget_limits(request, actor)?;
        let judge = |portfolio: &PortfolioState| {
            let pre_trade = PreTradeRequest {
                instrument,
                quote: valued_at,
                portfolio,
                policy,
                side: request.side,
                qty: request.qty,
                order_price,
                spread_bps: quote_spread_bps(quote),
                reduce_only: request.reduce_only,
                book_position_qty,
                requested_mode: RequestedMode::Paper,
            };
            match &limits {
                None => evaluate_corrected(&pre_trade, context),
                Some(limits) => evaluate_corrected_with_budget(
                    &pre_trade,
                    context,
                    &BudgetContext {
                        subject: &limits.subject,
                        budget: &limits.budget,
                        usage: &limits.usage,
                        today: limits.today,
                    },
                ),
            }
        };
        let (largest, same_side) = self.worst_cases(portfolio, request)?;
        let verdict = judge(&largest);
        if let Some(same_side) = same_side
            && verdict.approved
        {
            let second = judge(&same_side);
            if !second.approved {
                return Ok(second);
            }
        }
        Ok(verdict)
    }

    /// The budget `request` is charged to, with what is already used of it, or
    /// `None` when no budget gates the order.
    fn budget_limits(
        &self,
        request: &PreviewRequest,
        actor: Actor,
    ) -> Result<Option<BudgetLimits>, OmsError> {
        // A reduce-only order only closes exposure, so budgets do not gate it.
        // A budget that refused a close (a bot that spent its daily loss, or an
        // expired bot) would leave the position open exactly when the kill
        // switch or the flatten must close it (reviewer finding 2; budget.rs
        // leaves closing to the engine's FLATTEN action).
        if request.reduce_only {
            return Ok(None);
        }
        // A bot's book spends the bot's budget even when the operator confirms
        // its order; an agent's budget follows the agent actor.
        let subject = match actor {
            Actor::Bot(bot) => Some(BudgetSubject::Bot(bot)),
            Actor::Agent(agent) => Some(BudgetSubject::Agent(agent)),
            _ => bot_of(request.book).map(BudgetSubject::Bot),
        };
        let account = self.account_state()?;
        let Some((subject, budget)) = subject.and_then(|subject| {
            account
                .budgets
                .get(&subject)
                .copied()
                .map(|budget| (subject, budget))
        }) else {
            return Ok(None);
        };
        let usage = self.budget_usage(&subject, request.book)?;
        tracing::info!(
            target: "risk.budget_evaluated",
            book = %request.book,
            actor = %actor,
            orders_today = usage.orders_today,
            loss_today = %usage.loss_today,
            subject = ?subject,
            "risk budget evaluated"
        );
        let today = account
            .ledger
            .day
            .as_ref()
            .map(|day| day.trading_day)
            .ok_or(OmsError::Ledger {
                source: ProjectionError::NoTradingDay {
                    seq: self.projection.last_seq(),
                    account: self.config.account,
                },
            })?;
        Ok(Some(BudgetLimits {
            subject,
            budget,
            usage,
            today,
        }))
    }

    /// The ledger-derived counters one budget reads.
    ///
    /// `orders_today` counts only the subject's own consumption: orders on a
    /// bot's own book, or orders originated by an agent (a proposal the
    /// operator confirms still belongs to the proposing agent). `loss_today`
    /// is the exact loss of the book the order will trade (the bot's book, or
    /// for an agent the request's book), computed from the projection's
    /// per-book day-start baseline and inclusive of realized and unrealized
    /// `PnL`. Cash flows are excluded. A missing baseline fails closed as an
    /// error rather than assuming zero loss.
    fn budget_usage(&self, subject: &BudgetSubject, book: BookId) -> Result<BudgetUsage, OmsError> {
        let account = self.account_state()?;
        let day = account.ledger.day.as_ref().ok_or(OmsError::Ledger {
            source: ProjectionError::NoTradingDay {
                seq: self.projection.last_seq(),
                account: self.config.account,
            },
        })?;
        let today = day.trading_day;
        let timezone = account.timezone.clone();
        let mut orders_today: u32 = 0;
        for order in account.ledger.orders.values() {
            let belongs = match subject {
                BudgetSubject::Bot(bot) => order.book == BookId::Bot(*bot),
                BudgetSubject::Agent(agent) => match order.origin {
                    Some(origin) => origin == Actor::Agent(*agent),
                    // A legacy snapshot has no origin: count the order against
                    // every agent (conservative, never under-counts).
                    None => true,
                },
                // A subject this build does not know is charged conservatively.
                _ => true,
            };
            if !belongs {
                continue;
            }
            let order_day = trading_day(order.submitted_at, &timezone).map_err(|source| {
                OmsError::InvalidOrder {
                    reason: format!("unknown trading-day time zone: {source}"),
                }
            })?;
            if order_day == today {
                orders_today = orders_today.checked_add(1).ok_or(OmsError::Overflow {
                    what: "orders today",
                })?;
            }
        }
        let loss_book = match subject {
            BudgetSubject::Bot(bot) => BookId::Bot(*bot),
            // An agent's loss is the book its order will trade.
            _ => book,
        };
        let pnl = self
            .projection
            .book_day_pnl(&self.config.account, loss_book)?;
        let loss = Decimal::ZERO
            .checked_sub(pnl.total_pnl)
            .ok_or(OmsError::Overflow { what: "daily loss" })?;
        let loss_today = if loss > Decimal::ZERO {
            Money::new(loss, account.currency)
                .map_err(|_| OmsError::Overflow { what: "daily loss" })?
        } else {
            Money::zero(account.currency)
        };
        Ok(BudgetUsage {
            trading_day: today,
            orders_today,
            loss_today,
        })
    }

    /// The portfolio the evaluator reads, with the reduce-only fallback of
    /// D-049 (4) when the ratio denominators are not positive.
    ///
    /// The fallback is allowed only for an order that strictly reduces the
    /// *submitting book's* own position (P0-2): an account the projection cannot
    /// value must not let a flat book buy cover for another book's exposure.
    pub(super) fn portfolio_for_risk(
        &self,
        book: BookId,
        symbol: &str,
        side: OrderSide,
        qty: Qty,
        reduce_only: bool,
    ) -> Result<PortfolioState, OmsError> {
        match self.projection.to_portfolio_state(&self.config.account) {
            Ok(portfolio) => Ok(portfolio),
            Err(ProjectionError::UndefinedRatio { .. })
                if reduce_only && reduces(self.book_position(book, symbol)?, side, qty) =>
            {
                self.fallback_portfolio()
            }
            Err(source) => Err(OmsError::Ledger { source }),
        }
    }

    /// The submitting book's own signed position in `symbol` (P0-2).
    ///
    /// Only this book's `(book, symbol)` row is read; another book's position is
    /// never summed in, because the book that would take the risk is the only
    /// one that can answer whether an order reduces it. A book that is present
    /// with no row for the symbol is flat.
    ///
    /// The projection writes a book's row with the first flow, fill, funding or
    /// borrow that lands on it — its fold models an absent row as an empty book —
    /// so an absent *bot* row is an empty book and reads as [`Qty::ZERO`]. The
    /// manual book is written when the epoch opens and can never be absent; if
    /// it is, the epoch is corrupt and the order is refused rather than risked
    /// against a position the ledger does not hold.
    pub(super) fn book_position(&self, book: BookId, symbol: &str) -> Result<Qty, OmsError> {
        let account = self.account_state()?;
        match account.ledger.books.get(&book) {
            Some(state) => Ok(state
                .positions
                .get(symbol)
                .map_or(Qty::ZERO, |position| position.qty)),
            None if matches!(book, BookId::Bot(_)) => Ok(Qty::ZERO),
            None => Err(OmsError::InvalidOrder {
                reason: format!(
                    "the {book} book has no row in this epoch, so the position in {symbol} is unknown"
                ),
            }),
        }
    }

    /// A [`PortfolioState`] with zeros for the ratios the projection cannot
    /// compute, used only for a strictly reducing order (D-049 (4)).
    fn fallback_portfolio(&self) -> Result<PortfolioState, OmsError> {
        let account = self.account_state()?;
        let valuation = self.projection.valuation(&self.config.account)?;
        let day = account.ledger.day.as_ref().ok_or(OmsError::Ledger {
            source: ProjectionError::NoTradingDay {
                seq: self.projection.last_seq(),
                account: self.config.account,
            },
        })?;
        let equity = valuation.total.equity;
        let peak = account
            .ledger
            .peak_equity
            .map_or(equity, |peak| peak.max(equity));
        let mut positions = Vec::with_capacity(valuation.total.positions.len());
        for line in &valuation.total.positions {
            let average = line
                .avg_entry
                .round_dp_with_strategy(MAX_PRICE_SCALE, RoundingStrategy::MidpointNearestEven);
            let avg_entry_price = Price::new(average).map_err(|_| OmsError::Overflow {
                what: "position average entry price",
            })?;
            positions.push(Position {
                symbol: line.symbol.clone(),
                qty: line.qty,
                avg_entry_price,
                mark_price: line.mark,
                market_value_usd: line.market_value,
                unrealized_pnl_usd: line.unrealized_pnl,
                unrealized_pnl_pct: 0.0,
                realized_pnl_usd: line.realized_pnl,
                fees_paid_usd: line.fees_paid,
                stop_loss_price: None,
                take_profit_price: None,
                bot_id: bot_of(line.book),
                opened_at: line.opened_at,
                updated_at: line.updated_at,
            });
        }
        let open_orders = account
            .ledger
            .orders
            .values()
            .filter(|order| order.phase.is_open())
            .count();
        let filled_orders = account
            .ledger
            .orders
            .values()
            .filter(|order| order.phase == OrderPhase::Filled)
            .count();
        let count = |what: &'static str, value: usize| -> Result<u32, OmsError> {
            u32::try_from(value).map_err(|_| OmsError::Overflow { what })
        };
        Ok(PortfolioState {
            mode: OperationalMode::Paper,
            starting_capital_usd: account.ledger.starting_cash,
            net_deposits_usd: account
                .ledger
                .deposits
                .checked_sub(account.ledger.withdrawals)
                .ok_or(OmsError::Overflow {
                    what: "net deposits",
                })?,
            cash_balance_usd: valuation.total.cash,
            locked_margin_usd: valuation.total.locked_margin,
            equity_usd: equity,
            realized_pnl_usd: valuation.total.realized_pnl,
            unrealized_pnl_usd: valuation.total.unrealized_pnl,
            total_fees_usd: valuation.total.fees,
            peak_equity_usd: peak,
            drawdown_pct: 0.0,
            daily_start_equity_usd: day.start_of_day_equity,
            daily_pnl_pct: 0.0,
            leverage: 0.0,
            positions,
            equity_history: Vec::new(),
            attribution: Vec::new(),
            open_orders_count: count("open orders", open_orders)?,
            filled_orders_count: count("filled orders", filled_orders)?,
            updated_at: account.last_at,
        })
    }
}

/// One subject's budget and what is already used of it.
struct BudgetLimits {
    subject: BudgetSubject,
    budget: Budget,
    usage: BudgetUsage,
    today: jiff::civil::Date,
}

/// Whether an order strictly reduces `position`, using the evaluator's exact
/// definition: it moves against the position and is no larger than it.
pub(super) fn reduces(position: Qty, side: OrderSide, qty: Qty) -> bool {
    let against = match side {
        OrderSide::Buy => position.is_negative(),
        OrderSide::Sell => position.is_positive(),
        _ => false,
    };
    against && qty.amount().abs() <= position.amount().abs()
}

/// The quote's price when it is strictly positive.
pub(super) fn positive_price(quote: &MarketQuote) -> Option<Price> {
    quote.price.filter(Price::is_positive)
}

/// The price a proposed order is risked at: the most it can cost (P0-3).
///
/// A limit or stop-limit order can fill at its limit however far that is from
/// the mark, so it is risked at its limit — a buy can never pay more than its
/// limit. A sell is risked at `max(limit_price, quote_price)`: a sell limit
/// below the mark is marketable and opens at the mark, so the larger figure is
/// the exposure it creates. Every other order type is risked at the quote.
///
/// A limit-style order without a positive limit price is refused rather than
/// risked at the mark: falling back to the quote would understate the order's
/// worst case, which is exactly the hole this closes.
///
/// # Errors
///
/// [`OmsError::NoQuote`] when the quote has no positive price;
/// [`OmsError::InvalidOrder`] for a limit-style order with no positive limit
/// price.
pub(super) fn risk_price(
    order_type: OrderType,
    limit_price: Option<Price>,
    side: OrderSide,
    quote: &MarketQuote,
) -> Result<Price, OmsError> {
    let quote_price = positive_price(quote).ok_or_else(|| OmsError::NoQuote {
        symbol: quote.symbol.clone(),
    })?;
    match order_type {
        OrderType::Limit | OrderType::StopLimit => {
            let limit = limit_price
                .filter(Price::is_positive)
                .ok_or_else(|| OmsError::InvalidOrder {
                    reason: format!(
                        "a {order_type:?} order must carry a positive limit price to be risked at its worst case, got {}",
                        limit_price.map_or_else(|| "no limit price".to_owned(), |price| price.to_string())
                    ),
                })?;
            // A buy can never pay more than its limit, so the limit is its worst
            // cost even when the mark is higher: a bid resting below the market
            // cannot fill at the mark, and charging it the mark would refuse
            // orders that can never spend that much. A sell is the other way
            // round: a sell limit below the mark is marketable and opens at the
            // mark, so the larger figure is the exposure it creates. `OrderSide`
            // is non-exhaustive, so anything not a buy takes the cautious arm.
            Ok(if side == OrderSide::Buy {
                limit
            } else {
                core::cmp::max(limit, quote_price)
            })
        }
        _ => Ok(quote_price),
    }
}

/// [`risk_price`], for an order that may first wait for a trigger (AP-017).
///
/// A buy stop does not trade at today's price. It trades once the market has
/// risen to its trigger, and the order it becomes takes whatever that costs, so
/// the trigger is what it is risked at. A trailing buy stop follows the market
/// down and never up: the highest trigger it can have is its distance above the
/// current quote. A sell stop fires below the market and is risked at the quote,
/// the larger figure. A stop-limit cannot pay more than its limit.
///
/// # Errors
///
/// Those of [`risk_price`], and [`OmsError::Overflow`] when a trailing trigger
/// leaves the exact range.
pub(super) fn worst_price(
    order_type: OrderType,
    limit_price: Option<Price>,
    stop_price: Option<Price>,
    trailing_bps: Option<u32>,
    side: OrderSide,
    quote: &MarketQuote,
) -> Result<Price, OmsError> {
    const OVERFLOW: OmsError = OmsError::Overflow {
        what: "trailing stop trigger",
    };
    let price = risk_price(order_type, limit_price, side, quote)?;
    if order_type != OrderType::StopLoss {
        return Ok(price);
    }
    let trigger = match (stop_price, trailing_bps) {
        (Some(stop), _) => stop,
        (None, Some(bps)) if side == OrderSide::Buy => {
            let factor = Decimal::ONE
                .checked_add(Decimal::new(i64::from(bps), 4))
                .ok_or(OVERFLOW)?;
            price
                .amount()
                .checked_mul(factor)
                .and_then(|trigger| Price::new(trigger).ok())
                .ok_or(OVERFLOW)?
        }
        _ => price,
    };
    Ok(price.max(trigger))
}

/// The quoted spread in basis points, when both sides are usable.
pub(super) fn quote_spread_bps(quote: &MarketQuote) -> Option<f64> {
    let bid = quote.bid.filter(Price::is_positive)?;
    let ask = quote.ask.filter(Price::is_positive)?;
    if ask < bid {
        return None;
    }
    let mid = bid
        .amount()
        .checked_add(ask.amount())?
        .checked_div(Decimal::from(2))?;
    if mid <= Decimal::ZERO {
        return None;
    }
    let spread = ask.amount().checked_sub(bid.amount())?;
    spread
        .checked_mul(Decimal::from(10_000))?
        .checked_div(mid)?
        .to_f64()
}
