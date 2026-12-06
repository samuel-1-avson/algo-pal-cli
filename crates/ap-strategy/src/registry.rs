//! Lookup of the 14 built-in strategies and their metadata.

use crate::definition::{DEFINITIONS, StrategyDefinition};
use crate::id::StrategyId;
use crate::traits::Strategy;

/// A built-in strategy value: a zero-sized wrapper around its [`StrategyId`].
///
/// Behaviour lives in the shared dispatcher, so constructing one is free and
/// two values with the same id are identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BuiltInStrategy {
    id: StrategyId,
}

impl BuiltInStrategy {
    /// Wraps an id.
    #[must_use]
    pub const fn new(id: StrategyId) -> Self {
        Self { id }
    }
}

impl Strategy for BuiltInStrategy {
    fn id(&self) -> StrategyId {
        self.id
    }
}

impl From<StrategyId> for BuiltInStrategy {
    fn from(id: StrategyId) -> Self {
        Self::new(id)
    }
}

/// The static registry of built-in strategies.
#[derive(Debug)]
pub struct StrategyRegistry;

impl StrategyRegistry {
    /// Returns the strategy for `id`.
    #[must_use]
    pub const fn get(id: StrategyId) -> BuiltInStrategy {
        BuiltInStrategy::new(id)
    }

    /// Returns all 14 strategies in the reference registry order.
    #[must_use]
    pub fn all() -> [BuiltInStrategy; StrategyId::COUNT] {
        StrategyId::ALL.map(BuiltInStrategy::new)
    }

    /// Returns the metadata for `id`.
    ///
    /// The fallback is unreachable while [`StrategyId::ALL`] and the definition
    /// array stay in lockstep, which `registry_order_matches_the_definitions`
    /// asserts.
    #[must_use]
    pub fn definition(id: StrategyId) -> &'static StrategyDefinition {
        DEFINITIONS
            .iter()
            .find(|definition| definition.id == id)
            .unwrap_or(&DEFINITIONS[0])
    }

    /// Returns all 14 definitions in the reference registry order.
    #[must_use]
    pub fn definitions() -> &'static [StrategyDefinition] {
        &DEFINITIONS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_order_matches_the_definitions() {
        assert_eq!(DEFINITIONS.len(), StrategyId::COUNT);
        for (index, id) in StrategyId::ALL.into_iter().enumerate() {
            assert_eq!(DEFINITIONS[index].id, id);
            assert_eq!(StrategyRegistry::definition(id).id, id);
            assert_eq!(StrategyRegistry::get(id).id(), id);
        }
    }

    #[test]
    fn all_returns_every_id_in_order() {
        let all = StrategyRegistry::all();
        assert_eq!(all.len(), StrategyId::COUNT);
        for (index, id) in StrategyId::ALL.into_iter().enumerate() {
            assert_eq!(all[index].id(), id);
        }
    }
}
