//! Algo Pal domain core.
//!
//! Money and quantity newtypes, identifiers, time, and the shared domain types
//! ported from the TypeScript reference.

pub mod clock;
pub mod enums;
pub mod error;
pub mod ids;
pub mod instruments;
pub mod money;
pub mod types;

pub use clock::{Clock, SimClock, WallClock};
pub use error::{CoreError, Result};
pub use ids::{
    AgentId, AlertRuleId, AuditId, BotId, ClientId, FillId, IntentId, OrderId, PluginId, PositionId,
};
pub use money::{Currency, Money, Price, Qty};
