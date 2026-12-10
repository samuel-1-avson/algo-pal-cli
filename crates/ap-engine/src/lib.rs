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
//! Status: **placeholder**. The crate was created in Phase 1 so the workspace shape is real
//! and exposes no items today. No bot runner, scheduler, scanner or alert engine runs; the
//! P5b daemon drives `ap-oms` directly, and no crate in the workspace depends on this one.
