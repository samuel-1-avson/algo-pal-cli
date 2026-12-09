//! Stable identifiers of the pre-trade risk rules.

use std::fmt;

/// One pre-trade risk rule, in evaluation order.
///
/// Eighteen of the twenty-six variants are the reference's, in the order of
/// `lib/engine/risk.ts`; [`crate::evaluate_pre_trade`] emits exactly those
/// eighteen and [`RiskRule::as_str`] is the identifier stored in
/// [`ap_core::types::RiskCheckItem::rule`]. The other eight are Phase 5
/// additions: the four `BUDGET_*` rules, inserted directly after
/// `GLOBAL_KILL_SWITCH`, and the four gross/net leverage and perpetual margin
/// rules, inserted between `LEVERAGE_AND_SHORT_POLICY` and
/// `POSITION_CONCENTRATION`. The reference's eighteen keep their relative order
/// around those inserts. Not every rule runs for every order; see the
/// evaluators for when each one is present.
///
/// Two of the eighteen are refinements of `REDUCE_ONLY_FLAG` (P0-2): a
/// reduce-only order that fails to reduce is reported as
/// `REDUCE_ONLY_NO_POSITION` when the submitting book holds nothing at all, and
/// as `REDUCE_ONLY_EXCEEDS_POSITION` when it holds a position smaller than the
/// order. `REDUCE_ONLY_FLAG` itself still covers the "position on the wrong
/// side" case, which is what the reference's message describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum RiskRule {
    /// Real-money execution stays locked.
    LiveExecutionLock,
    /// The global kill switch blocks new risk; `DISCONNECT` also blocks a
    /// reducing close (D-035).
    GlobalKillSwitch,
    /// A bot's or agent's single-order notional budget.
    BudgetNotional,
    /// A bot's or agent's orders-per-day budget.
    BudgetOrdersPerDay,
    /// A bot's or agent's daily loss budget.
    BudgetLossPerDay,
    /// A bot's or agent's budget expiry.
    BudgetExpired,
    /// Freeze-new-positions or reduce-only mode admits only reducing orders.
    ReduceOnlyGuard,
    /// An order flagged reduce-only must reduce an open position.
    ReduceOnlyFlag,
    /// A reduce-only order from a book holding no position in the instrument.
    ReduceOnlyNoPosition,
    /// A reduce-only order larger than the book's own position, so part of it
    /// would open new risk.
    ReduceOnlyExceedsPosition,
    /// New risk is blocked around high-impact macro releases.
    EconomicBlackoutWindow,
    /// The instrument must be tradable in paper mode.
    InstrumentEligibility,
    /// Quantity and reference price must be positive.
    OrderParameters,
    /// The quote must be fresh and come from a healthy feed.
    DataFreshness,
    /// The quoted spread must be within the policy limit.
    SpreadThreshold,
    /// The order notional must be within the policy limit.
    MaxOrderNotional,
    /// A buy must be covered by available cash.
    AvailableCapital,
    /// The order must not open a short under the default 1x policy.
    LeverageAndShortPolicy,
    /// Gross exposure must stay within the policy leverage cap.
    GrossLeverageCap,
    /// Net exposure must stay within the policy leverage cap.
    NetLeverageCap,
    /// A perpetual order must leave enough free margin for its initial margin.
    PerpMargin,
    /// The mark must stay clear of the estimated liquidation price.
    LiquidationDistance,
    /// The resulting position must stay within the concentration limit.
    PositionConcentration,
    /// The number of open positions must stay within the policy limit.
    MaxOpenPositions,
    /// The daily loss circuit breaker.
    DailyLossBreaker,
    /// The account drawdown circuit breaker.
    MaxDrawdownBreaker,
}

impl RiskRule {
    /// Every rule, in evaluation order.
    pub const ALL: [Self; 26] = [
        Self::LiveExecutionLock,
        Self::GlobalKillSwitch,
        Self::BudgetNotional,
        Self::BudgetOrdersPerDay,
        Self::BudgetLossPerDay,
        Self::BudgetExpired,
        Self::ReduceOnlyGuard,
        Self::ReduceOnlyFlag,
        Self::ReduceOnlyNoPosition,
        Self::ReduceOnlyExceedsPosition,
        Self::EconomicBlackoutWindow,
        Self::InstrumentEligibility,
        Self::OrderParameters,
        Self::DataFreshness,
        Self::SpreadThreshold,
        Self::MaxOrderNotional,
        Self::AvailableCapital,
        Self::LeverageAndShortPolicy,
        Self::GrossLeverageCap,
        Self::NetLeverageCap,
        Self::PerpMargin,
        Self::LiquidationDistance,
        Self::PositionConcentration,
        Self::MaxOpenPositions,
        Self::DailyLossBreaker,
        Self::MaxDrawdownBreaker,
    ];

    /// The reference identifier, for example `MAX_ORDER_NOTIONAL`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LiveExecutionLock => "LIVE_EXECUTION_LOCK",
            Self::GlobalKillSwitch => "GLOBAL_KILL_SWITCH",
            Self::BudgetNotional => "BUDGET_NOTIONAL",
            Self::BudgetOrdersPerDay => "BUDGET_ORDERS_PER_DAY",
            Self::BudgetLossPerDay => "BUDGET_LOSS_PER_DAY",
            Self::BudgetExpired => "BUDGET_EXPIRED",
            Self::ReduceOnlyGuard => "REDUCE_ONLY_GUARD",
            Self::ReduceOnlyFlag => "REDUCE_ONLY_FLAG",
            Self::ReduceOnlyNoPosition => "REDUCE_ONLY_NO_POSITION",
            Self::ReduceOnlyExceedsPosition => "REDUCE_ONLY_EXCEEDS_POSITION",
            Self::EconomicBlackoutWindow => "ECONOMIC_BLACKOUT_WINDOW",
            Self::InstrumentEligibility => "INSTRUMENT_ELIGIBILITY",
            Self::OrderParameters => "ORDER_PARAMETERS",
            Self::DataFreshness => "DATA_FRESHNESS",
            Self::SpreadThreshold => "SPREAD_THRESHOLD",
            Self::MaxOrderNotional => "MAX_ORDER_NOTIONAL",
            Self::AvailableCapital => "AVAILABLE_CAPITAL",
            Self::LeverageAndShortPolicy => "LEVERAGE_AND_SHORT_POLICY",
            Self::GrossLeverageCap => "GROSS_LEVERAGE_CAP",
            Self::NetLeverageCap => "NET_LEVERAGE_CAP",
            Self::PerpMargin => "PERP_MARGIN",
            Self::LiquidationDistance => "LIQUIDATION_DISTANCE",
            Self::PositionConcentration => "POSITION_CONCENTRATION",
            Self::MaxOpenPositions => "MAX_OPEN_POSITIONS",
            Self::DailyLossBreaker => "DAILY_LOSS_BREAKER",
            Self::MaxDrawdownBreaker => "MAX_DRAWDOWN_BREAKER",
        }
    }
}

impl fmt::Display for RiskRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::RiskRule;

    #[test]
    fn every_rule_has_a_unique_reference_identifier_in_order() {
        let names: Vec<&str> = RiskRule::ALL.iter().map(|rule| rule.as_str()).collect();
        let unique: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), 26);
        assert!(RiskRule::ALL.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(RiskRule::MaxOrderNotional.to_string(), "MAX_ORDER_NOTIONAL");
        // The four budget rules sit directly after the kill switch, where
        // corrected mode inserts their rows, and before the reduce-only checks
        // and the blackout window.
        assert_eq!(RiskRule::ALL[1], RiskRule::GlobalKillSwitch);
        assert_eq!(RiskRule::ALL[2], RiskRule::BudgetNotional);
        assert_eq!(RiskRule::ALL[3], RiskRule::BudgetOrdersPerDay);
        assert_eq!(RiskRule::ALL[4], RiskRule::BudgetLossPerDay);
        assert_eq!(RiskRule::ALL[5], RiskRule::BudgetExpired);
        assert_eq!(RiskRule::ALL[6], RiskRule::ReduceOnlyGuard);
        // The four corrected-mode exposure rules sit between the short policy
        // and the concentration check, matching the documented sequence.
        for (index, rule) in RiskRule::ALL.iter().enumerate() {
            let expected = match rule {
                RiskRule::GrossLeverageCap => Some(RiskRule::LeverageAndShortPolicy),
                RiskRule::NetLeverageCap => Some(RiskRule::GrossLeverageCap),
                RiskRule::PerpMargin => Some(RiskRule::NetLeverageCap),
                RiskRule::LiquidationDistance => Some(RiskRule::PerpMargin),
                RiskRule::PositionConcentration => Some(RiskRule::LiquidationDistance),
                _ => None,
            };
            if let Some(previous) = expected {
                assert_eq!(RiskRule::ALL[index - 1], previous, "{rule} out of order");
            }
        }
    }
}
