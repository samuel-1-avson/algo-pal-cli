//! The [`Strategy`] trait every built-in (and later DSL or WASM) strategy
//! implements.

use std::fmt;

use ap_core::types::Candle;

use crate::definition::StrategyDefinition;
use crate::dispatcher::evaluate_strategy_at_bar;
use crate::id::StrategyId;
use crate::registry::StrategyRegistry;
use crate::signal::StrategySignal;
use crate::snapshot::IndicatorSnapshot;

/// A deterministic per-bar signal generator.
///
/// Implementations must be pure: no clock, no randomness, no I/O, and no order
/// path. `evaluate` may read `candles[..=i]` and the matching snapshot prefix,
/// and must never read a bar after `i` (the parity contract in AGENTS.md §3.4).
///
/// The default `evaluate` body routes the call to the shared port of
/// `evaluateStrategyAtBar`, so a built-in only has to report its id.
pub trait Strategy: fmt::Debug + Send + Sync {
    /// Identifier of this strategy.
    fn id(&self) -> StrategyId;

    /// Metadata for this strategy.
    fn definition(&self) -> &'static StrategyDefinition {
        StrategyRegistry::definition(self.id())
    }

    /// Evaluates the strategy at bar `index`.
    ///
    /// Returns [`StrategySignal::Hold`] when the index is outside the series or
    /// before the reference's `i < 2` guard, exactly like the reference.
    fn evaluate(
        &self,
        candles: &[Candle],
        snapshot: &IndicatorSnapshot,
        index: usize,
    ) -> StrategySignal {
        evaluate_strategy_at_bar(self.id(), candles, snapshot, index)
    }
}
