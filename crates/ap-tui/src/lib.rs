//! Ratatui terminal user interface.
//!
//! Phase 4 builds the TUI against an [`ap_api::ApiClient`] trait object:
//! [`InProcessClient`] answers market-history and backtest calls from the local
//! store. The account, the bots and the limits belong to the daemon, and
//! [`daemon`] watches it read only.
//!
//! The architecture is Elm-style (`TARGET_ARCHITECTURE` §9.4):
//!
//! ```text
//! key event → Action → reduce(state, action) → Vec<Effect>
//!                    ↘ AppState → render(frame, state)
//! ```
//!
//! `reduce` and `render` are pure. The async shell in [`event`] owns the
//! crossterm event stream, the frame tick, and the blocking effect workers;
//! [`app`] owns the terminal modes and restores them on quit, on drop, and from
//! the panic hook. Nothing awaits inside a render pass.

#![warn(missing_docs)]
// The gated `live` trading feature is declared by the Phase 10 build gate, not
// by this phase's manifest. The cfg stays in the source so live-only state
// literally does not exist in a build without the feature; until the manifest
// declares it, `check-cfg` needs this allowance at crate level (item-level
// allowances do not apply to `#[cfg]` on enum variants).
#![allow(unexpected_cfgs)]

pub mod action;
pub mod app;
pub mod chrome;
pub mod client;
pub mod cmdline;
pub mod daemon;
pub mod event;
pub mod keymap;
pub mod kill;
pub mod layout;
pub mod live;
pub mod live_s1;
pub mod palette;
pub mod preset;
pub mod reduce;
pub mod render;
pub mod saved_theme;
pub mod state;
pub mod tape_bars;
pub mod theme;
pub mod ticket;
pub mod widgets;
pub mod workspaces;

pub use action::{Action, RequestId, RequestKind, RequestTarget, ResearchResult, ResearchStudy};
pub use app::{TerminalSession, draw_frame, run};
pub use chrome::{
    ChromeState, MarketClockReading, RailCounts, RailMode, TelemetryBand, TelemetryMode,
};
pub use client::InProcessClient;
pub use cmdline::{Command, CommandError, CommandLineState, LayoutCommand};
pub use daemon::{DaemonLink, DaemonState, WatchedLedger};
pub use event::{
    FrameLimiter, LoopOptions, SharedClient, WHEEL_ROWS, action_for_event, action_for_input_event,
    apply_startup_to_state, clock_actions, command_line_action, execute_effect,
    execute_layout_effect_in_dir, normal_mode_action, palette_action, run_with, run_with_startup,
    theme_modal_action,
};
pub use keymap::{Keymap, KeymapError};
pub use kill::{KillControl, kill_confirm_action};
pub use layout::{
    Axis, Direction, Divider, FrameOptions, FrameRegions, Geometry, Hit, LayoutNode, LayoutTree,
    PaneRect, Split, SplitBounds, SplitId, Viewport, frame_regions, frame_regions_with,
};
pub use live::{LiveFeedConfig, LiveVenue, StartupOptions, spawn_live_feed};
pub use palette::{Entry, PaletteState, entries as palette_entries, filtered as palette_filtered};
pub use preset::{
    LayoutNodeDto, LayoutPreset, LayoutProfile, PresetError, layouts_dir_with,
    list_profiles_in_dir, load_profile_from_dir, save_profile_to_dir, tearsheets_dir_with,
};
pub use reduce::{Effect, TearsheetJob, reduce, run_tearsheet_export};
pub use render::{
    PLAIN_ENV, plain_requested, plain_requested_from_env, render_plain, render_with_theme,
};
pub use state::{
    AppState, ChartStyle, ChromeHit, ConnectionState, DataState, Mode, OverlayPreset, PaneId,
    PaneState, ResearchTab, StatusState, ThemeModalState, Workspace,
};
pub use theme::{
    ColorCapability, ColorRole, ImageProtocol, Movement, NO_COLOR_ENV, Palette, ResolveOptions,
    ResolvedTheme, Rgb, SurfaceTokens, THEME_ENV, Theme, ThemeError, ThemeName,
    active as active_theme, detect_color_capability, detect_image_protocol,
    detect_image_protocol_from_env, no_color_requested, resolve, resolve as resolve_theme,
    surfaces_for,
};
pub use widgets::clock::{MarketSessionStatus, MarketVenue};
pub use widgets::help::HelpView;
pub use widgets::status::{FeedHealth, FeedProvider, FeedStatus, StatusBar, UtcClock};
pub use widgets::toast::{MAX_VISIBLE_TOASTS, Toast, ToastSeverity, Toasts};

use std::io;

/// Errors returned by the TUI shell itself.
///
/// API failures are not shell errors: [`run`] records them in the status bar so
/// the interface still opens when the data source is unavailable.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TuiError {
    /// The terminal could not be initialized, drawn, or read.
    #[error("terminal I/O failed: {0}")]
    Io(#[from] io::Error),
}
