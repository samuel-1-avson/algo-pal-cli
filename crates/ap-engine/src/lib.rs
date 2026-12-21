//! Actors, event bus, scheduler, bot runtime, and alert engine for the always-on paper
//! trading system.
//!
//! Architecture: `docs/rust-tui/TARGET_ARCHITECTURE.md` section 6.8, "Engine and bots
//! (`ap-engine`)".
//!
//! Target: Phase 5, "Engine, OMS, risk, bots, daemon (5 weeks)", in
//! `docs/rust-tui/ROADMAP_AND_IMPLEMENTATION_PLAN.md`; `PROGRESS.md` splits that phase into
//! P5a and P5b (D-031), and this crate belongs to P5b: the actor system and bus, bot runners
//! on `BarClosed`, the guarded bot lifecycle, the scheduler (day roll, snapshots, calendar
//! refresh), the scanner, and governance jobs that propose changes.
//!
//! Status: **runtime core**. The event vocabulary and the broadcast bus exist
//! ([`event`], [`bus`]), the guarded lifecycle is in [`bot`], [`runner`]
//! evaluates a bot's bounded window at the tail of every closed bar, and
//! [`execution::execute`] walks a decision through the OMS preview and confirm
//! as `Actor::Bot` so the engine still never writes the ledger. Next: the
//! scheduler and the daemon wiring.
//!
//! # Boundaries
//!
//! - Input is closed bars only. A forming bar is never handed to a runner
//!   (golden rule 4), and [`event::BarClose`] is the only way a bar enters the
//!   engine.
//! - The bus is a notification path, not a ledger (D-077): a reader that falls
//!   behind resyncs from the store.
//! - A bot evaluates a bounded window and is blind to anything after its tail
//!   (D-076).

pub mod alerts;
pub mod bars;
pub mod bot;
pub mod bus;
pub mod engine;
pub mod event;
pub mod execution;
mod position;
pub mod registry;
pub mod runner;
pub mod scheduler;
mod shadow_arena;

pub use bars::MarkBarBuilder;
pub use bot::{
    BotControl, BotRecord, BotSize, BotSpec, BotState, BotTransitionError, DEFAULT_STOP_ATR_MULT,
    SpecError,
};
pub use bus::EventBus;
pub use engine::{
    BotOutcome, Engine, EngineError, EngineStatus, LATEST_DECISION, PersistedBot, SeriesStatus,
    UnfilledSeries, closed_late, record_bar_mark,
};
pub use event::{BarClose, BotDecision, EngineEvent};
pub use execution::{Executed, ExecutionError, execute, protect};
pub use registry::{REGISTRY_VERSION, RegistryError, RegistryFile};
pub use runner::{BotRunner, WarmUpError};
pub use scheduler::{Job, JobKind, Scheduler, SchedulerConfig, SchedulerError};
pub use shadow_arena::{
    ShadowScore, ShadowScoreboard, ShadowSlippage, ShadowStrategy, validate_shadow_count,
};
