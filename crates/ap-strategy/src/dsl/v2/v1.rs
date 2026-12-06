//! Adapters from the validated DSL v1 strategy shape.
//!
//! The v1 parser has already normalized and allowlisted every condition, so
//! this module only converts text to AST nodes and copies the risk metadata.
//! It never re-parses YAML and never touches the v1 module's behavior.

use super::ast::v1_predicate_ast;
use super::error::DslV2Error;
use super::model::{ConditionGroup, DslV2Risk, GroupKind};
use crate::dsl::parse::ParsedYamlStrategy;

/// Converts one v1 condition list into a v2 group.
pub(super) fn group(
    conditions: &[String],
    kind: GroupKind,
) -> Result<ConditionGroup, Vec<DslV2Error>> {
    if conditions.is_empty() {
        return Err(vec![DslV2Error::new(
            super::error::DslV2ErrorCode::MissingField,
            format!(
                "a v1 strategy must have at least one {} condition",
                kind.as_str()
            ),
        )]);
    }
    let mut expressions = Vec::with_capacity(conditions.len());
    let mut errors = Vec::new();
    for condition in conditions {
        match v1_predicate_ast(condition) {
            Ok(expression) => expressions.push(expression),
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        Ok(ConditionGroup {
            kind,
            conditions: expressions,
        })
    } else {
        Err(errors)
    }
}

/// Copies v1 risk fields into the v2 risk metadata.
///
/// The v1 parser already clamped every value; `leverage` is always `1` by
/// policy and sizing is not part of the v1 shape.
pub(super) fn risk(strategy: &ParsedYamlStrategy) -> DslV2Risk {
    DslV2Risk {
        risk_per_trade_pct: strategy.risk_per_trade_pct,
        stop_loss_atr_mult: strategy.stop_loss_atr_mult,
        stop_loss_atr_len: 14,
        take_profit_rr: strategy.take_profit_rr,
        trailing_stop_atr_mult: strategy.trailing_stop_atr_mult,
        cooldown_bars: strategy.cooldown_bars,
        leverage: 1,
        sizing: None,
    }
}
