//! The application state tree.
//!
//! Phase 4 foundation plus the tiling layer:
//!
//! - five workspaces, each with one or more tabs,
//! - every tab owns a [`LayoutTree`], a focused pane, and a zoom flag,
//! - one pane list per tab with per-pane scroll offset and selected row,
//! - the viewport size and any in-flight split drag.
//!
//! Everything is a plain struct tree that only [`crate::reduce::reduce`]
//! mutates. Nothing here reads a clock, a file, or the network, so a whole
//! session can be replayed deterministically in a unit test.
//!
//! [`AppState::geometry`] and [`AppState::hit_test`] run the same layout solver
//! the renderer uses, which is why a click can never land on a different pane
//! than the one under the cursor.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::widgets::strategy_table::{Accuracy, StrategyView};
use ap_api::{
    BacktestRunRequest, CandlesResponse, DaemonSnapshot, HealthResponse, HealthStatus,
    SqlQueryResponse, StrategyDetail, StrategySummary,
};
use ap_backtest::{BacktestResult, CpcvResult, MonteCarloResult, WalkForwardResult};
use ap_core::Price;
use ap_core::enums::{AssetClass, OperationalMode, ProviderId, Timeframe};
use ap_core::instruments::InstrumentRegistry;
use ap_core::types::Candle;
use ap_data::{Bar, BookDelta, BookLevel, BookSnapshot, MarketEvent, timeframe_millis};
use ap_strategy::IndicatorSnapshot;
use jiff::Timestamp;
use ratatui::layout::{Position, Rect};

use crate::action::{
    IndicatorOutput, RequestId, RequestKind, RequestTarget, ResearchResult, ResearchStudy,
};
use crate::chrome::{
    ChromeState, HEADER_CLOCK_MIN, MarketClockReading, PULSE_BOOK_LEVELS, PULSE_SPARK_POINTS,
    Pulse, RailCounts, RailMode, TelemetryMode, price_as_f64,
};
use crate::client::HistoryCoverage;
use crate::cmdline::CommandLineState;
use crate::daemon::{DaemonLink, DaemonState, WatchedLedger, is_running};
use crate::layout::{
    Axis, Direction, FrameOptions, FrameRegions, Geometry, Hit, LayoutTree, MAX_RATIO,
    RAIL_EXPANDED_WIDTH, RAIL_WIDTH, SplitId, Viewport, frame_regions_with,
};
use crate::palette::PaletteState;
use crate::theme::ThemeName;
use crate::widgets::chart::ChartScale;
use crate::widgets::clock::MarketVenue;
use crate::widgets::help;
use crate::widgets::nav_rail::rail_layout;
use crate::widgets::sanitize;
use crate::widgets::status::kill_switch_area;
use crate::widgets::status::{FeedHealth, FeedProvider, FeedStatus, UtcClock};
use crate::widgets::toast::{ToastSeverity, Toasts};

/// One of the five top-level workspaces (`TARGET_ARCHITECTURE` §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Workspace {
    /// Backtest runner, strategy lab, and report.
    Research,
    /// Watchlist, chart, order book, news, and calendar (five panes).
    Markets,
    /// Order ticket, blotter, and positions.
    Execution,
    /// Bots, strategy manager, and agent console.
    Intelligence,
    /// Risk policy, audit, and health.
    Governance,
}

impl Workspace {
    /// Every workspace in rail order.
    pub const ALL: [Self; 5] = [
        Self::Research,
        Self::Markets,
        Self::Execution,
        Self::Intelligence,
        Self::Governance,
    ];

    /// Position in [`Self::ALL`], used to index per-workspace state.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Research => 0,
            Self::Markets => 1,
            Self::Execution => 2,
            Self::Intelligence => 3,
            Self::Governance => 4,
        }
    }

    /// The single-letter badge shown in the navigation rail.
    #[must_use]
    pub const fn badge(self) -> char {
        match self {
            Self::Research => 'R',
            Self::Markets => 'M',
            Self::Execution => 'E',
            Self::Intelligence => 'I',
            Self::Governance => 'G',
        }
    }

    /// Stable lowercase identifier used in TOML profiles and CLI verbs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Markets => "markets",
            Self::Execution => "execution",
            Self::Intelligence => "intelligence",
            Self::Governance => "governance",
        }
    }

    /// Parses a workspace identifier case-insensitively.
    #[must_use]
    pub fn parse_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "research" | "r" => Some(Self::Research),
            "markets" | "market" | "m" => Some(Self::Markets),
            "execution" | "exec" | "e" => Some(Self::Execution),
            "intelligence" | "intel" | "i" => Some(Self::Intelligence),
            "governance" | "gov" | "g" => Some(Self::Governance),
            _ => None,
        }
    }

    /// The workspace name shown in the status bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Research => "Research",
            Self::Markets => "Markets",
            Self::Execution => "Execution",
            Self::Intelligence => "Intelligence",
            Self::Governance => "Governance",
        }
    }

    /// Placeholder pane titles for this workspace, in focus order.
    ///
    /// Phase 4 task T06 onward replaces these with real widgets.
    #[must_use]
    pub const fn panes(self) -> &'static [&'static str] {
        match self {
            Self::Research => &["Backtest", "Strategy Lab", "Report"],
            Self::Markets => &[WATCHLIST_TITLE, "Chart", "Order Book", "News", "Calendar"],
            Self::Execution => &["Order Ticket", "Blotter", "Positions"],
            Self::Intelligence => &["Bots", "Strategies", "Agent Console"],
            Self::Governance => &["Risk Policy", "Audit", "Health"],
        }
    }

    /// The next workspace in rail order, wrapping at the end.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Research => Self::Markets,
            Self::Markets => Self::Execution,
            Self::Execution => Self::Intelligence,
            Self::Intelligence => Self::Governance,
            Self::Governance => Self::Research,
        }
    }

    /// The previous workspace in rail order, wrapping at the start.
    #[must_use]
    pub const fn previous(self) -> Self {
        match self {
            Self::Research => Self::Governance,
            Self::Markets => Self::Research,
            Self::Execution => Self::Markets,
            Self::Intelligence => Self::Execution,
            Self::Governance => Self::Intelligence,
        }
    }
}

/// Stable index of one pane inside the current workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(usize);

impl PaneId {
    /// Wraps a zero-based pane index.
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self(index)
    }

    /// The zero-based index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// One pane in a tab.
///
/// The foundation only carries a title and a little view state; the body is a
/// placeholder drawn by [`crate::render`]. Every field is `Copy`, so a pane can
/// be snapshotted for tests without cloning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneState {
    /// Focus identity.
    pub id: PaneId,
    /// Title shown in the pane border.
    pub title: &'static str,
    /// Vertical scroll offset, in rows, clamped to zero.
    pub scroll: u16,
    /// Row selected by a mouse click, relative to the pane top.
    pub selected_row: Option<u16>,
    /// How many source bars one chart column represents in this pane.
    pub chart_scale: ChartScale,
}

impl PaneState {
    /// The pane's title.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        self.title
    }

    /// How many source bars one chart column represents in this pane.
    #[must_use]
    pub const fn chart_scale(&self) -> ChartScale {
        self.chart_scale
    }
}

/// One tab of a workspace: panes plus the tree that arranges them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TabState {
    name: String,
    panes: Vec<PaneState>,
    tree: LayoutTree,
    focus: PaneId,
    zoomed: bool,
}

impl TabState {
    fn new(name: &str, workspace: Workspace) -> Self {
        let panes = panes_for(workspace);
        let focus = panes.first().map_or(PaneId::new(0), |pane| pane.id);
        let tree = match workspace {
            Workspace::Markets => LayoutTree::markets_hero_default(),
            Workspace::Research => LayoutTree::research_hero_default(),
            Workspace::Execution | Workspace::Intelligence | Workspace::Governance => {
                LayoutTree::three_pane_default()
            }
        };
        Self {
            name: name.to_owned(),
            panes,
            tree,
            focus,
            zoomed: false,
        }
    }

    fn pane(&self, pane: PaneId) -> Option<&PaneState> {
        self.panes.get(pane.index())
    }
}

/// The tabs of one workspace and the active tab index.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkspaceState {
    tabs: Vec<TabState>,
    active: usize,
}

impl WorkspaceState {
    fn new(workspace: Workspace) -> Self {
        Self {
            tabs: vec![TabState::new("main", workspace)],
            active: 0,
        }
    }

    fn active_tab(&self) -> &TabState {
        // Invariant: `tabs` is built with one element and is never emptied.
        &self.tabs[self.active]
    }

    fn active_tab_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active]
    }
}

/// Trading mode shown in the always-visible badge.
///
/// Real-money execution is a compile-time feature that stays off (AGENTS.md
/// golden rule 1): [`Mode::Live`] exists only when `ap-tui` is built with the
/// gated `live` feature, which the manifest does not declare yet. Nothing in
/// this crate can construct it today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Mode {
    /// Simulated paper trading with virtual funds.
    Paper,
    /// Testnet execution against a venue sandbox.
    Testnet,
    /// Real-money execution; compiled in only by the gated `live` feature.
    #[cfg(feature = "live")]
    Live,
}

impl Mode {
    /// The badge spelling.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Paper => "PAPER",
            Self::Testnet => "TESTNET",
            #[cfg(feature = "live")]
            Self::Live => "LIVE",
        }
    }

    /// Whether this build includes the gated live-trading feature.
    ///
    /// Always `false` in every build, test, and CI job today; the check exists
    /// so the safety tests can assert the gate rather than trust it.
    #[must_use]
    pub const fn live_available() -> bool {
        #[cfg(feature = "live")]
        {
            true
        }
        #[cfg(not(feature = "live"))]
        {
            false
        }
    }
}

/// Whether the app last reached its data source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ConnectionState {
    /// The last health probe succeeded.
    Online,
    /// No endpoint answered.
    Offline,
}

impl ConnectionState {
    /// The status-line spelling.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
        }
    }
}

/// Fields rendered in the top status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusState {
    /// Mode badge.
    pub mode: Mode,
    /// Connection indicator.
    pub connection: ConnectionState,
    /// Schema version reported by the endpoint, when one answered.
    pub api_version: Option<String>,
    /// Last human-readable status. Never contains secrets.
    pub message: String,
    /// Health of every market-data provider, in display order.
    pub feeds: Vec<FeedStatus>,
    /// The most recent provider switch, as `(from, to)`, when the live feed is
    /// running a chain and had to promote a fallback.
    pub failover: Option<(FeedProvider, FeedProvider)>,
    /// The UTC clock the shell last injected. Rendering never reads one.
    pub clock: Option<UtcClock>,
}

impl Default for StatusState {
    fn default() -> Self {
        Self {
            mode: Mode::Paper,
            connection: ConnectionState::Offline,
            api_version: None,
            message: "starting".to_owned(),
            feeds: FeedStatus::unknown_all(),
            failover: None,
            clock: None,
        }
    }
}

impl StatusState {
    /// Records a healthy endpoint.
    pub fn set_online(&mut self, api_version: &str) {
        self.connection = ConnectionState::Online;
        self.api_version = Some(api_version.to_owned());
        "ready".clone_into(&mut self.message);
    }

    /// Records an endpoint that answered but is not fully healthy.
    pub fn set_degraded(&mut self, api_version: &str, detail: Option<&str>) {
        self.connection = ConnectionState::Online;
        self.api_version = Some(api_version.to_owned());
        self.message = detail.map_or_else(
            || "degraded".to_owned(),
            |detail| format!("degraded: {detail}"),
        );
    }

    /// Records that no endpoint answered.
    pub fn set_offline(&mut self, reason: &str) {
        self.connection = ConnectionState::Offline;
        self.message = format!("offline: {reason}");
    }
}

/// High-resolution or classic chart rendering style for the Markets chart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChartStyle {
    /// Subpixel Unicode half-block candlesticks (`▀`/`▄`/`█` + `│`/`╵`/`╷` wicks).
    #[default]
    HdCandle,
    /// Subpixel half-block Heikin-Ashi candlesticks.
    HdHeikinAshi,
    /// High-resolution 2×4 Braille line chart.
    BrailleLine,
    /// High-resolution 2×4 Braille shaded area chart.
    BrailleArea,
    /// Multi-row fractional-block price matrix (`widgets::price_matrix`).
    PriceMatrix,
    /// Single-row block Ribbon (`widgets::price_matrix`).
    PriceRibbon,
    /// Classic reference ASCII candle chart (`widgets::chart`).
    ClassicAscii,
}

impl ChartStyle {
    /// Cycles to the next chart style in display order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::HdCandle => Self::HdHeikinAshi,
            Self::HdHeikinAshi => Self::BrailleLine,
            Self::BrailleLine => Self::BrailleArea,
            Self::BrailleArea => Self::PriceMatrix,
            Self::PriceMatrix => Self::PriceRibbon,
            Self::PriceRibbon => Self::ClassicAscii,
            Self::ClassicAscii => Self::HdCandle,
        }
    }

    /// Short uppercase badge label shown in the chart header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::HdCandle => "HD CANDLE",
            Self::HdHeikinAshi => "HD HEIKIN",
            Self::BrailleLine => "BRAILLE LINE",
            Self::BrailleArea => "BRAILLE AREA",
            Self::PriceMatrix => "MATRIX",
            Self::PriceRibbon => "RIBBON",
            Self::ClassicAscii => "CLASSIC ASCII",
        }
    }

    /// Stable `snake_case` identifier used in TOML layout profiles.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HdCandle => "hd_candle",
            Self::HdHeikinAshi => "hd_heikin_ashi",
            Self::BrailleLine => "braille_line",
            Self::BrailleArea => "braille_area",
            Self::PriceMatrix => "price_matrix",
            Self::PriceRibbon => "price_ribbon",
            Self::ClassicAscii => "classic_ascii",
        }
    }

    /// Parses a chart style identifier case-insensitively.
    #[must_use]
    pub fn parse_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hd_candle" | "candle" | "candles" | "hd" => Some(Self::HdCandle),
            "hd_heikin_ashi" | "heikin" | "ha" | "heikin-ashi" => Some(Self::HdHeikinAshi),
            "braille_line" | "line" | "braille" => Some(Self::BrailleLine),
            "braille_area" | "area" => Some(Self::BrailleArea),
            "price_matrix" | "matrix" | "blocks" => Some(Self::PriceMatrix),
            "price_ribbon" | "ribbon" => Some(Self::PriceRibbon),
            "classic_ascii" | "ascii" | "classic" => Some(Self::ClassicAscii),
            _ => None,
        }
    }

    /// True for the two `widgets::price_matrix` styles.
    #[must_use]
    pub const fn is_matrix(self) -> bool {
        matches!(self, Self::PriceMatrix | Self::PriceRibbon)
    }
}

/// Asset-class filter for the Markets watchlist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WatchFilter {
    /// Every row.
    #[default]
    All,
    /// Crypto pairs.
    Crypto,
    /// FX pairs.
    Fx,
    /// Commodities.
    Cmd,
    /// Equities.
    Eq,
}

/// Title of the Markets watchlist pane.
///
/// The watchlist is the one pane whose rows the app owns end to end, so its
/// title is how selection clamping and page scrolling recognise it.
pub(crate) const WATCHLIST_TITLE: &str = "Watchlist";

/// The watchlist rows the Markets pane opens on, in display order.
///
/// The generated universe follows them, so the headline cross-asset rows stay
/// at the top and every other row is a symbol one of the three venues lists.
const WATCHLIST_HEAD: [&str; 5] = ["BTC/USD", "ETH/USD", "SOL/USD", "XAU/USD", "PAXG/USD"];

/// Every row the watchlist can draw: [`WATCHLIST_HEAD`] first, then the
/// generated venue universe in liquidity order, without duplicates.
///
/// Built once. `ap_data::UNIVERSE` is sorted most-liquid-first by 24 h traded
/// value, so the top of the list is what a trader scrolls first.
#[must_use]
pub fn watchlist_symbols() -> &'static [&'static str] {
    static ROWS: OnceLock<Vec<&'static str>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let mut rows = WATCHLIST_HEAD.to_vec();
        rows.extend(
            ap_data::UNIVERSE
                .iter()
                .map(|entry| entry.symbol)
                .filter(|symbol| !WATCHLIST_HEAD.iter().any(|head| head == symbol)),
        );
        rows
    })
}

/// Asset class of `symbol`, or `None` when nothing classifies it.
///
/// The instrument registry wins where it carries an entry — `PAXG/USD` is a
/// commodity there even though the venues list it as a perp — and the
/// generated universe classifies everything else.
fn asset_class_of(symbol: &str) -> Option<AssetClass> {
    static REGISTRY: OnceLock<Option<InstrumentRegistry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| InstrumentRegistry::load().ok())
        .as_ref()
        .and_then(|registry| registry.get(symbol))
        .map(|instrument| instrument.asset_class)
        .or_else(|| ap_data::universe_entry(symbol).map(|entry| entry.asset_class))
}

impl WatchFilter {
    /// Every filter, in pill order.
    pub const ALL: [Self; 5] = [Self::All, Self::Crypto, Self::Fx, Self::Cmd, Self::Eq];

    /// Cycles to the next filter.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Crypto,
            Self::Crypto => Self::Fx,
            Self::Fx => Self::Cmd,
            Self::Cmd => Self::Eq,
            Self::Eq => Self::All,
        }
    }

    /// Short pill label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Crypto => "CRYPTO",
            Self::Fx => "FX",
            Self::Cmd => "CMD",
            Self::Eq => "EQ",
        }
    }

    /// True when `symbol` belongs to this class.
    ///
    /// A symbol nothing classifies shows under `ALL` only, so a filter never
    /// hides a row behind a guess.
    #[must_use]
    pub fn matches(self, symbol: &str) -> bool {
        let Some(class) = asset_class_of(symbol) else {
            return self == Self::All;
        };
        match self {
            Self::All => true,
            Self::Crypto => class == AssetClass::Crypto,
            Self::Fx => class == AssetClass::Forex,
            Self::Cmd => class == AssetClass::Commodities,
            Self::Eq => matches!(class, AssetClass::Stocks | AssetClass::Indices),
        }
    }
}

/// Technical indicator overlay preset drawn on the Markets chart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OverlayPreset {
    /// EMA 20 + EMA 50 trend ribbons.
    #[default]
    TrendEma,
    /// Bollinger Bands (20, 2σ) + session VWAP.
    BandsVwap,
    /// Full overlay suite (EMA 20/50 + BB + VWAP + R1/S1).
    FullSuite,
    /// Price action and volume only.
    Clean,
}

impl OverlayPreset {
    /// Cycles to the next overlay preset in display order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::TrendEma => Self::BandsVwap,
            Self::BandsVwap => Self::FullSuite,
            Self::FullSuite => Self::Clean,
            Self::Clean => Self::TrendEma,
        }
    }

    /// Short badge label shown in the chart header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TrendEma => "EMA 20/50",
            Self::BandsVwap => "BB+VWAP",
            Self::FullSuite => "FULL",
            Self::Clean => "CLEAN",
        }
    }

    /// Stable `snake_case` identifier used in TOML layout profiles.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TrendEma => "trend_ema",
            Self::BandsVwap => "bands_vwap",
            Self::FullSuite => "full_suite",
            Self::Clean => "clean",
        }
    }

    /// Parses an overlay preset identifier case-insensitively.
    #[must_use]
    pub fn parse_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "trend_ema" | "ema" | "trend" => Some(Self::TrendEma),
            "bands_vwap" | "bb" | "vwap" | "bands" => Some(Self::BandsVwap),
            "full_suite" | "all" | "full" => Some(Self::FullSuite),
            "clean" | "off" | "none" => Some(Self::Clean),
            _ => None,
        }
    }
}

/// Maximum recent live tick prices kept per symbol for sparklines.
const MAX_LIVE_SPARK_POINTS: usize = 48;

/// Maximum book depth per side kept in [`LiveOrderBook`].
const MAX_LIVE_BOOK_LEVELS: usize = 20;

/// Upper bound on how many candles a live chart series keeps.
///
/// A live feed may grow the loaded series up to this many bars before the
/// oldest are evicted, so an indefinitely running session stays bounded.
/// History explicitly loaded above this cap is kept in full: a live append
/// never trims a series below the number of bars the store returned.
const MAX_LIVE_SERIES_BARS: usize = 5_000;

/// Stored output of the last interactive `DuckDB` `:sql` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlResultState {
    /// Query text executed in `DuckDB`.
    pub query: String,
    /// Returned columns, formatted rows, and execution stats.
    pub response: SqlQueryResponse,
}

/// One loaded timeframe tile inside [`MtfGridState`].
#[derive(Debug, Clone, PartialEq)]
pub struct MtfPaneData {
    /// Bar interval displayed by this tile.
    pub timeframe: Timeframe,
    /// Closed candles for this interval.
    pub response: CandlesResponse,
    /// Technical indicators computed over `response.candles`.
    pub indicators: Option<IndicatorSnapshot>,
    /// Bars present when the series was last loaded from the store.
    ///
    /// Live appends never trim below this count (see [`MAX_LIVE_SERIES_BARS`]).
    pub loaded_candles: usize,
}

/// State of the synchronized 2×2 multi-timeframe Markets chart grid.
#[derive(Debug, Clone, PartialEq)]
pub struct MtfGridState {
    /// Whether the Markets chart pane renders the 2×2 MTF grid.
    pub enabled: bool,
    /// Target symbol across all 4 timeframe tiles.
    pub symbol: String,
    /// Four ordered timeframes rendered top-left, top-right, bottom-left, bottom-right.
    pub timeframes: [Timeframe; 4],
    /// Loaded candle series for each configured timeframe.
    pub panes: Vec<MtfPaneData>,
    /// Shared crosshair timestamp (Unix ms) synchronized across every tile.
    pub crosshair_time_ms: Option<i64>,
}

impl Default for MtfGridState {
    fn default() -> Self {
        Self {
            enabled: false,
            symbol: "BTC/USD".to_owned(),
            timeframes: [Timeframe::M1, Timeframe::M15, Timeframe::H1, Timeframe::H4],
            panes: Vec::new(),
            crosshair_time_ms: None,
        }
    }
}

impl MtfGridState {
    /// Finds loaded data for `timeframe`, if present.
    #[must_use]
    pub fn pane_for(&self, timeframe: Timeframe) -> Option<&MtfPaneData> {
        self.panes.iter().find(|pane| pane.timeframe == timeframe)
    }

    /// Inserts or replaces closed candles for `response.timeframe`.
    pub fn store_pane(&mut self, response: CandlesResponse) {
        let loaded_candles = response.candles.len();
        let indicators = if response.candles.is_empty() {
            None
        } else {
            Some(IndicatorSnapshot::from_candles(&response.candles))
        };
        if let Some(existing) = self
            .panes
            .iter_mut()
            .find(|pane| pane.timeframe == response.timeframe)
        {
            existing.response = response;
            existing.indicators = indicators;
            existing.loaded_candles = loaded_candles;
        } else {
            self.panes.push(MtfPaneData {
                timeframe: response.timeframe,
                response,
                indicators,
                loaded_candles,
            });
        }
    }

    /// Collects timestamps (Unix ms, ascending) from the finest loaded timeframe.
    #[must_use]
    pub fn timeline_millis(&self) -> Vec<i64> {
        self.panes
            .iter()
            .filter(|pane| !pane.response.candles.is_empty())
            .min_by_key(|pane| timeframe_millis(pane.timeframe))
            .map(|pane| {
                pane.response
                    .candles
                    .iter()
                    .map(|candle| candle.time.as_millisecond())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Live top-of-book quote accumulated from WebSocket ticks and trades.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveQuote {
    /// Normalized symbol.
    pub symbol: String,
    /// Streaming venue.
    pub venue: ProviderId,
    /// Most recent observed price.
    pub last: Price,
    /// Best bid when supplied by the venue ticker.
    pub bid: Option<Price>,
    /// Best ask when supplied by the venue ticker.
    pub ask: Option<Price>,
    /// Previous distinct price observed on the stream.
    pub prev: Option<Price>,
    /// Price 24 hours before the latest tick, when the venue's ticker says.
    pub open_24h: Option<Price>,
    /// Rolling recent prices for watchlist sparklines.
    pub history: Vec<f64>,
}

/// Live L2 order book assembled from WebSocket snapshots and deltas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveOrderBook {
    /// Normalized symbol.
    pub symbol: String,
    /// Streaming venue.
    pub venue: ProviderId,
    /// Bid levels sorted best (highest price) first.
    pub bids: Vec<BookLevel>,
    /// Ask levels sorted best (lowest price) first.
    pub asks: Vec<BookLevel>,
    /// Latest venue book sequence number, when provided.
    pub sequence: Option<u64>,
    /// Levels a side to keep: as many as the venue maintains, up to
    /// [`MAX_LIVE_BOOK_LEVELS`]. One that a change pushes further out is dropped,
    /// because the venue does not say what becomes of it.
    levels: usize,
}

impl LiveOrderBook {
    /// An empty ladder attributed to `venue`.
    #[must_use]
    pub fn empty(symbol: &str, venue: ProviderId) -> Self {
        Self {
            symbol: symbol.to_owned(),
            venue,
            bids: Vec::new(),
            asks: Vec::new(),
            sequence: None,
            levels: MAX_LIVE_BOOK_LEVELS,
        }
    }

    /// Whether this ladder has a snapshot to apply deltas to.
    #[must_use]
    pub fn has_baseline(&self) -> bool {
        self.sequence.is_some() || !self.bids.is_empty() || !self.asks.is_empty()
    }

    /// Replaces both sides from a validated [`BookSnapshot`].
    pub fn apply_snapshot(&mut self, snapshot: &BookSnapshot) {
        self.venue = snapshot.venue;
        self.bids.clone_from(&snapshot.bids);
        self.asks.clone_from(&snapshot.asks);
        self.levels = MAX_LIVE_BOOK_LEVELS.min(snapshot.bids.len().max(snapshot.asks.len()));
        self.sequence = snapshot.sequence;
        self.arrange();
    }

    /// Sorts both sides best first and drops what is out of [`Self::levels`].
    fn arrange(&mut self) {
        self.bids
            .sort_by_key(|level| std::cmp::Reverse(level.price));
        self.bids.truncate(self.levels);
        self.asks.sort_by_key(|level| level.price);
        self.asks.truncate(self.levels);
    }

    /// Applies an incremental [`BookDelta`] (`qty == 0` removes a level).
    pub fn apply_delta(&mut self, delta: &BookDelta) {
        self.venue = delta.venue;
        self.sequence = delta.sequence;
        apply_side_deltas(&mut self.bids, &delta.bids);
        apply_side_deltas(&mut self.asks, &delta.asks);
        self.arrange();
    }

    /// Returns `(spread_abs, spread_bps)` when both top bid and top ask exist.
    #[must_use]
    pub fn spread(&self) -> Option<(Price, f64)> {
        let bid = self.bids.first()?.price.amount();
        let ask = self.asks.first()?.price.amount();
        if ask < bid {
            return None;
        }
        let diff = ask - bid;
        let bid_f = bid.to_string().parse::<f64>().ok()?;
        let ask_f = ask.to_string().parse::<f64>().ok()?;
        let diff_f = (ask_f - bid_f).max(0.0);
        let mid_f = f64::midpoint(ask_f, bid_f);
        let bps = if mid_f > 0.0 {
            (diff_f / mid_f) * 10_000.0
        } else {
            0.0
        };
        let price = Price::new(diff).ok()?;
        Some((price, bps))
    }
}

fn apply_side_deltas(levels: &mut Vec<BookLevel>, updates: &[BookLevel]) {
    for update in updates {
        if let Some(pos) = levels.iter().position(|lvl| lvl.price == update.price) {
            if update.is_removal() {
                levels.remove(pos);
            } else {
                levels[pos] = *update;
            }
        } else if !update.is_removal() {
            levels.push(*update);
        }
    }
}

/// Real-time WebSocket preview state (`--live-feed` / `algopal live`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LiveMarketState {
    /// True when live WebSocket streaming has been started for the session.
    pub active: bool,
    /// True when the stream is the multi-venue public tape (`--universe`).
    ///
    /// No single venue speaks for it: the status bar and the watchlist name the
    /// tape instead of whichever ticker happened to arrive last.
    pub tape: bool,
    /// Streaming venue feeding this preview.
    pub venue: Option<ProviderId>,
    /// Latest live quotes indexed by symbol.
    pub quotes: BTreeMap<String, LiveQuote>,
    /// Lowercased base asset to quote key, so a mismatched suffix lookup is a
    /// map probe instead of a scan over every quote.
    pub by_base: BTreeMap<String, String>,
    /// Lowercased full symbol to quote key, for case-insensitive lookups.
    pub by_lower: BTreeMap<String, String>,
    /// Latest live L2 order books indexed by symbol.
    pub books: BTreeMap<String, LiveOrderBook>,
    /// Count of market events ingested so far.
    pub event_count: u64,
}

impl LiveMarketState {
    /// Looks up a live quote matching `symbol`.
    ///
    /// Exact key first, then case-insensitively, then by base asset; both
    /// fallbacks are index probes, so a 760-symbol watchlist costs a handful of
    /// `BTreeMap` lookups per row instead of a scan over every quote.
    #[must_use]
    pub fn quote_for(&self, symbol: &str) -> Option<&LiveQuote> {
        if let Some(exact) = self.quotes.get(symbol) {
            return Some(exact);
        }
        let lowered = symbol.to_lowercase();
        if let Some(quote) = self
            .by_lower
            .get(&lowered)
            .and_then(|key| self.quotes.get(key))
        {
            return Some(quote);
        }
        self.by_base
            .get(&base_of(symbol))
            .and_then(|key| self.quotes.get(key))
    }

    /// Looks up a live order book matching `symbol` (case-insensitive exact or base match).
    #[must_use]
    pub fn book_for(&self, symbol: &str) -> Option<&LiveOrderBook> {
        if let Some(exact) = self.books.get(symbol) {
            return Some(exact);
        }
        let base = symbol.split('/').next().unwrap_or(symbol);
        self.books.iter().find_map(|(k, v)| {
            (k.eq_ignore_ascii_case(symbol)
                || k.split('/')
                    .next()
                    .is_some_and(|kb| kb.eq_ignore_ascii_case(base)))
            .then_some(v)
        })
    }
}

/// The views available inside the Research Report pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ResearchTab {
    /// Backtest report plus study headlines.
    #[default]
    Overview,
    /// Rolling walk-forward analysis.
    WalkForward,
    /// Combinatorial purged cross-validation analysis.
    Cpcv,
    /// Seeded block-bootstrap Monte Carlo analysis.
    MonteCarlo,
}

impl ResearchTab {
    /// Every tab in cycling order.
    pub const ALL: [Self; 4] = [
        Self::Overview,
        Self::WalkForward,
        Self::Cpcv,
        Self::MonteCarlo,
    ];

    /// Short label shown in the pane's tab strip.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::WalkForward => "Walk-Forward",
            Self::Cpcv => "CPCV",
            Self::MonteCarlo => "MC",
        }
    }

    /// The next tab, wrapping after the last one.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Overview => Self::WalkForward,
            Self::WalkForward => Self::Cpcv,
            Self::Cpcv => Self::MonteCarlo,
            Self::MonteCarlo => Self::Overview,
        }
    }
}

/// Everything the TUI has loaded from its data endpoint.
///
/// The fields are plain owned values: the reducer stores a response here and
/// the render pass only borrows it. Nothing in this struct is a handle, a lock,
/// or a future.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DataState {
    /// Built-in strategy listings, in registry order.
    pub strategies: Vec<StrategySummary>,
    /// Whether [`Self::strategies`] has been fetched at least once.
    pub strategies_loaded: bool,
    /// Metadata of the most recently opened strategy.
    pub strategy_detail: Option<StrategyDetail>,
    /// Most recently loaded candle window.
    pub candles: Option<CandlesResponse>,
    /// Precomputed indicator snapshot aligned to [`Self::candles`].
    ///
    /// Written only by [`AppState::apply_indicators`], from the worker's answer.
    pub indicators: Option<IndicatorSnapshot>,
    /// Generation of the newest indicator job dispatched for [`Self::candles`].
    ///
    /// Monotonic within a session. Every job carries it out and every answer
    /// carries it back, so an answer from a window that has since been replaced
    /// can be recognised and dropped.
    pub indicators_generation: u64,
    /// Generation of the indicator job still computing, if any.
    ///
    /// This is the loading indicator: `Some` while the maths runs, cleared by
    /// the matching success *or* failure, and owned by the newest job so a
    /// stale completion cannot clear it early.
    pub indicators_loading: Option<u64>,
    /// Directional accuracy of each built-in strategy over the loaded candles,
    /// in registry order. Filled by the same off-thread job as the snapshot
    /// (see `strategy_table`), never on the reducer thread.
    pub strategy_accuracy: Vec<Option<Accuracy>>,
    /// The Strategies table's filter, sort and bar settings.
    pub strategy_view: StrategyView,
    /// Most recently completed backtest report.
    pub backtest: Option<BacktestResult>,
    /// The closed bars that report was made from, replaced together with it;
    /// empty when the endpoint did not hand them over.
    pub backtest_candles: Arc<[Candle]>,
    /// The request that report answers, replaced together with it.
    pub report_request: Option<BacktestRunRequest>,
    /// How much of the window in that request the report's bars cover.
    pub coverage: Option<HistoryCoverage>,
    /// Active Research Report tab. Studies open on their own tab when loaded.
    pub research_tab: ResearchTab,
    /// The request studies replay verbatim: the backtest that is running, or
    /// the one behind the report on screen.
    pub last_backtest_request: Option<BacktestRunRequest>,
    /// Most recent walk-forward result, cleared when a new backtest starts.
    pub walk_forward: Option<WalkForwardResult>,
    /// Most recent CPCV result, cleared when a new backtest starts.
    pub cpcv: Option<CpcvResult>,
    /// Most recent Monte Carlo result, cleared when a new backtest starts.
    pub monte_carlo: Option<MonteCarloResult>,
    /// Most recent `DuckDB` `:sql` query table.
    pub sql_result: Option<SqlResultState>,
    /// Synchronized 2×2 multi-timeframe Markets chart state.
    pub mtf: MtfGridState,
    /// Real-time `--live-feed` WS quotes, order books, and streamed bars.
    pub live: LiveMarketState,
    /// Last API failure, cleared by the next successful call.
    pub last_error: Option<String>,
    /// Requests dispatched but not yet answered.
    ///
    /// Counts replaced requests too: their workers cannot be stopped, so they
    /// are still running.
    pub pending_requests: u32,
    /// Generation of the last request dispatched, whatever it was for.
    pub request_generation: u64,
    /// The request each target waits for, by generation.
    ///
    /// An answer is applied only if its request is still in here (F11).
    pub awaited: BTreeMap<RequestTarget, u64>,
}

/// A split drag started by pressing on a divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SplitDrag {
    split: SplitId,
    axis: Axis,
    outer: Rect,
}

/// The `F4` display modal's state.
///
/// `cursor` is the theme under live preview, and `original` is the theme the
/// modal opened on. Esc restores the runtime override the modal captured when
/// it opened, so an override that was absent stays absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeModalState {
    /// The theme in effect when the modal opened.
    pub original: ThemeName,
    /// The theme under the cursor, previewed live.
    pub cursor: ThemeName,
    /// The runtime override before the modal opened, restored on cancel.
    previous_override: Option<ThemeName>,
}

/// The status-line text a running indicator job replaced.
///
/// A candle load takes the status line over to say what it is computing; this
/// is what it found there, so a finished job can put it back instead of
/// leaving a stale "computing…" behind forever.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IndicatorBanner {
    /// The text written while the job runs.
    shown: String,
    /// The text to restore when it finishes.
    previous: String,
}

/// The complete state of one TUI session.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppState {
    workspace: Workspace,
    workspaces: [WorkspaceState; 5],
    status: StatusState,
    data: DataState,
    toasts: Toasts,
    help_visible: bool,
    help_scroll: u16,
    palette: PaletteState,
    command_line: CommandLineState,
    running: bool,
    dirty: bool,
    viewport: Viewport,
    drag: Option<SplitDrag>,
    theme_override: Option<ThemeName>,
    theme_modal: Option<ThemeModalState>,
    kill: crate::kill::KillControl,
    ticket: crate::ticket::TicketControl,
    chart_style: ChartStyle,
    matrix_window: crate::widgets::price_matrix::MatrixWindow,
    matrix_volume: bool,
    matrix_cursor: Option<usize>,
    watch_filter: WatchFilter,
    watch_stars: std::collections::BTreeSet<String>,
    watch_stars_only: bool,
    overlay_preset: OverlayPreset,
    active_layout_preset: String,
    saved_layouts: Vec<String>,
    chrome: ChromeState,
    daemon: DaemonState,
    /// The status-line text a running indicator job replaced, restored when
    /// that job finishes (see [`AppState::begin_indicator_load`]).
    indicator_banner: Option<IndicatorBanner>,
    /// Bars in the main chart series when it was last loaded from the store.
    ///
    /// Live appends never trim the series below this count.
    candles_loaded: usize,
    /// Frames whose draw pass exceeded [`FRAME_DROP_THRESHOLD`].
    frame_drops: u64,
}

/// A render pass slower than this is counted as a dropped frame.
const FRAME_DROP_THRESHOLD: Duration = Duration::from_millis(50);

/// A click on the shell chrome rather than a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChromeHit {
    /// A workspace row of the navigation rail.
    Workspace(Workspace),
    /// The rail's `^K` palette action.
    Palette,
    /// The rail's `^J` AI-terminal action.
    AiTerminal,
    /// The rail's expand/collapse toggle.
    RailToggle,
    /// The status bar's pinned `[KILL]` control.
    KillSwitch,
}

impl AppState {
    /// A fresh session on the Research workspace, marked dirty so the first
    /// frame always draws.
    #[must_use]
    pub fn new() -> Self {
        Self {
            workspace: Workspace::Research,
            workspaces: Workspace::ALL.map(WorkspaceState::new),
            status: StatusState::default(),
            data: DataState::default(),
            toasts: Toasts::default(),
            help_visible: false,
            help_scroll: 0,
            palette: PaletteState::default(),
            command_line: CommandLineState::default(),
            running: true,
            dirty: true,
            viewport: Viewport::default(),
            drag: None,
            theme_override: None,
            theme_modal: None,
            kill: crate::kill::KillControl::default(),
            ticket: crate::ticket::TicketControl::default(),
            chart_style: ChartStyle::default(),
            matrix_window: crate::widgets::price_matrix::MatrixWindow::default(),
            matrix_volume: true,
            matrix_cursor: None,
            watch_filter: WatchFilter::default(),
            watch_stars: std::collections::BTreeSet::new(),
            watch_stars_only: false,
            overlay_preset: OverlayPreset::default(),
            active_layout_preset: "default".to_owned(),
            saved_layouts: Vec::new(),
            chrome: ChromeState::default(),
            daemon: DaemonState::default(),
            indicator_banner: None,
            candles_loaded: 0,
            frame_drops: 0,
        }
    }

    /// How many source bars one chart column represents in the focused pane.
    #[must_use]
    pub fn chart_scale(&self) -> ChartScale {
        let tab = self.current_tab();
        tab.panes
            .get(tab.focus.index())
            .map_or(ChartScale::ONE, PaneState::chart_scale)
    }

    /// Sets the focused pane's chart view scale. Returns whether it changed.
    pub fn set_chart_scale(&mut self, scale: ChartScale) -> bool {
        let focus = self.current_tab().focus;
        let Some(pane) = self.current_tab_mut().panes.get_mut(focus.index()) else {
            return false;
        };
        if pane.chart_scale == scale {
            return false;
        }
        pane.chart_scale = scale;
        true
    }

    /// The active workspace.
    #[must_use]
    pub const fn workspace(&self) -> Workspace {
        self.workspace
    }

    /// The focused pane of the active tab.
    #[must_use]
    pub fn focus(&self) -> PaneId {
        self.current_tab().focus
    }

    /// The panes of the active tab, in stable title order.
    #[must_use]
    pub fn panes(&self) -> &[PaneState] {
        &self.current_tab().panes
    }

    /// One pane of the active tab.
    #[must_use]
    pub fn pane(&self, pane: PaneId) -> Option<&PaneState> {
        self.current_tab().pane(pane)
    }

    /// The split tree of the active tab.
    #[must_use]
    pub fn layout(&self) -> &LayoutTree {
        &self.current_tab().tree
    }

    /// Whether the focused pane is zoomed to the whole body.
    #[must_use]
    pub fn zoomed(&self) -> bool {
        self.current_tab().zoomed
    }

    /// The command palette state.
    #[must_use]
    pub const fn palette(&self) -> &PaletteState {
        &self.palette
    }

    /// The command palette state, for reducer-owned mutations.
    pub(crate) fn palette_mut(&mut self) -> &mut PaletteState {
        &mut self.palette
    }

    /// Whether the command palette is on screen.
    #[must_use]
    pub const fn palette_visible(&self) -> bool {
        self.palette.is_open()
    }

    /// The `:` command-line state.
    #[must_use]
    pub const fn command_line(&self) -> &CommandLineState {
        &self.command_line
    }

    /// The `:` command-line state, for reducer-owned mutations.
    pub(crate) fn command_line_mut(&mut self) -> &mut CommandLineState {
        &mut self.command_line
    }

    /// Whether the command line is on screen.
    #[must_use]
    pub const fn command_line_visible(&self) -> bool {
        self.command_line.is_open()
    }

    /// Number of tabs in the active workspace.
    #[must_use]
    pub fn tab_count(&self) -> usize {
        self.workspaces[self.workspace.index()].tabs.len()
    }

    /// Index of the active tab.
    #[must_use]
    pub fn active_tab(&self) -> usize {
        self.workspaces[self.workspace.index()].active
    }

    /// Name of the active tab.
    #[must_use]
    pub fn tab_name(&self) -> &str {
        &self.current_tab().name
    }

    /// Name of one tab of the active workspace.
    #[must_use]
    pub fn tab_name_at(&self, index: usize) -> Option<&str> {
        self.workspaces[self.workspace.index()]
            .tabs
            .get(index)
            .map(|tab| tab.name.as_str())
    }

    /// The terminal size all geometry is solved against.
    #[must_use]
    pub const fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// The split being dragged, when a mouse drag is in flight.
    #[must_use]
    pub fn drag(&self) -> Option<SplitId> {
        self.drag.map(|drag| drag.split)
    }

    /// The fixed chrome regions at the current viewport.
    #[must_use]
    pub fn frame_regions(&self) -> FrameRegions {
        let (min_width, min_height) = HEADER_CLOCK_MIN;
        frame_regions_with(
            self.viewport,
            FrameOptions {
                show_tabs: self.tab_count() > 1,
                telemetry: self.chrome.telemetry.visible_at(self.viewport.height),
                header: self.chrome.header_clock
                    && self.viewport.width >= min_width
                    && self.viewport.height >= min_height,
                rail_width: if self.rail_expanded() {
                    RAIL_EXPANDED_WIDTH
                } else {
                    RAIL_WIDTH
                },
            },
        )
    }

    /// Shell-chrome state: clocks, rail and strip modes, telemetry, pulse.
    #[must_use]
    pub const fn chrome(&self) -> &ChromeState {
        &self.chrome
    }

    /// What the session knows about the daemon.
    #[must_use]
    pub const fn daemon(&self) -> &DaemonState {
        &self.daemon
    }

    /// What a pane may claim about the account at the session's clock.
    #[must_use]
    pub fn daemon_link(&self) -> DaemonLink<'_> {
        self.daemon.link(self.chrome.instant)
    }

    /// Whether the labelled rail is drawn at the current viewport.
    #[must_use]
    pub const fn rail_expanded(&self) -> bool {
        self.chrome.rail.expanded_at(self.viewport.width)
    }

    /// Resolves a cell to a chrome control, or `None` for panes and dead
    /// chrome. Uses the same rectangles the render pass draws.
    #[must_use]
    pub fn chrome_hit(&self, column: u16, row: u16) -> Option<ChromeHit> {
        let regions = self.frame_regions();
        let point = Position::new(column, row);
        if kill_switch_area(regions.status).is_some_and(|area| area.contains(point)) {
            return Some(ChromeHit::KillSwitch);
        }
        if !regions.rail.contains(point) {
            return None;
        }
        let layout = rail_layout(regions.rail, self.rail_expanded());
        let hit = |slot: Option<Rect>| slot.is_some_and(|rect| rect.contains(point));
        if let Some(index) = layout.workspaces.iter().position(|slot| hit(*slot)) {
            return Workspace::ALL.get(index).copied().map(ChromeHit::Workspace);
        }
        if hit(layout.palette) {
            Some(ChromeHit::Palette)
        } else if hit(layout.ai) {
            Some(ChromeHit::AiTerminal)
        } else if hit(layout.toggle) {
            Some(ChromeHit::RailToggle)
        } else {
            None
        }
    }

    /// The pane rectangles of the active tab.
    ///
    /// While zoomed, the focused pane is the only visible pane.
    #[must_use]
    pub fn geometry(&self) -> Geometry {
        let tab = self.current_tab();
        let zoom = tab.zoomed.then_some(tab.focus);
        tab.tree.geometry(self.frame_regions().body, zoom)
    }

    /// Resolves a cell to a pane or divider, or `None` for chrome.
    #[must_use]
    pub fn hit_test(&self, column: u16, row: u16) -> Option<Hit> {
        self.geometry().hit_test(Position::new(column, row))
    }

    /// The status-bar fields.
    #[must_use]
    pub const fn status(&self) -> &StatusState {
        &self.status
    }

    /// Everything loaded from the data endpoint.
    #[must_use]
    pub const fn data(&self) -> &DataState {
        &self.data
    }

    /// The queued toasts.
    #[must_use]
    pub const fn toasts(&self) -> &Toasts {
        &self.toasts
    }

    /// The help overlay's scroll offset, in lines.
    #[must_use]
    pub const fn help_scroll(&self) -> u16 {
        self.help_scroll
    }

    /// Whether the help overlay is visible.
    #[must_use]
    pub const fn help_visible(&self) -> bool {
        self.help_visible
    }

    /// Whether the event loop should keep running.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// Whether the state changed since the last draw.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Marks the state as rendered.
    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    /// Marks the state as needing a redraw, for events the reducer does not
    /// model (a terminal resize, for example).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Records the terminal size. Geometry is re-solved on demand.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        if self.viewport == viewport {
            return;
        }
        self.viewport = viewport;
        self.drag = None;
        self.dirty = true;
    }

    /// Applies a health report to the status fields.
    pub fn apply_health(&mut self, health: &HealthResponse) {
        self.status.mode = match health.mode {
            OperationalMode::Testnet => Mode::Testnet,
            _ => Mode::Paper,
        };
        if health.status == HealthStatus::Ok {
            self.status.set_online(&health.api_version);
        } else {
            self.status
                .set_degraded(&health.api_version, health.detail.as_deref());
        }
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Records an unreachable endpoint in the status fields.
    pub fn report_offline(&mut self, reason: &str) {
        self.status.set_offline(reason);
        self.dirty = true;
    }

    /// Queues a toast and records it in the exec log. Blank and
    /// control-only messages are ignored.
    pub(crate) fn notify(&mut self, severity: ToastSeverity, message: &str) {
        if self.toasts.push(severity, message) {
            self.chrome.log.push(Some(severity), message);
            self.dirty = true;
        }
    }

    // -- chrome -----------------------------------------------------------

    /// Re-evaluates the venue clock and session for `instant`.
    pub(crate) fn set_market_clock(&mut self, instant: Timestamp) {
        self.chrome.instant = Some(instant);
        let reading = MarketClockReading::evaluate(instant, self.chrome.venue);
        if self.chrome.clock != reading {
            self.chrome.clock = reading;
            self.dirty = true;
        }
        // An answer ages even when no failure is reported.
        self.show_daemon_in_chrome();
    }

    /// Pairs the UTC clock with `venue`, re-evaluating immediately.
    pub(crate) fn set_venue(&mut self, venue: MarketVenue) {
        if self.chrome.venue == venue {
            return;
        }
        self.chrome.venue = venue;
        self.chrome.clock = self
            .chrome
            .instant
            .and_then(|instant| MarketClockReading::evaluate(instant, venue));
        self.dirty = true;
    }

    /// Sets the rail policy.
    pub(crate) fn set_rail_mode(&mut self, mode: RailMode) {
        if self.chrome.rail != mode {
            self.chrome.rail = mode;
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Flips the rail between expanded and collapsed at the current width.
    pub(crate) fn toggle_rail(&mut self) {
        let next = if self.rail_expanded() {
            RailMode::Collapsed
        } else {
            RailMode::Expanded
        };
        self.set_rail_mode(next);
    }

    /// Sets the telemetry-strip policy.
    pub(crate) fn set_telemetry_mode(&mut self, mode: TelemetryMode) {
        if self.chrome.telemetry != mode {
            self.chrome.telemetry = mode;
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Flips the strip between shown and hidden at the current height.
    pub(crate) fn toggle_telemetry(&mut self) {
        let next = if self.chrome.telemetry.visible_at(self.viewport.height) {
            TelemetryMode::Off
        } else {
            TelemetryMode::On
        };
        self.set_telemetry_mode(next);
    }

    /// Shows or hides the block-clock header.
    pub(crate) fn set_header_clock(&mut self, on: bool) {
        if self.chrome.header_clock != on {
            self.chrome.header_clock = on;
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Switches strict 7-bit ASCII glyphs.
    pub(crate) fn set_ascii(&mut self, on: bool) {
        if self.chrome.ascii != on {
            self.chrome.ascii = on;
            self.dirty = true;
        }
    }

    /// Opens or closes the exec-log drawer.
    pub(crate) fn toggle_exec_log(&mut self) {
        self.chrome.log_open = !self.chrome.log_open;
        self.dirty = true;
    }

    /// Starts watching the daemon of `ledger`.
    pub(crate) fn watch_daemon(&mut self, ledger: WatchedLedger) {
        self.daemon.watch(ledger);
        self.show_daemon_in_chrome();
        self.dirty = true;
    }

    /// Records one answer of the daemon.
    pub(crate) fn daemon_heard(&mut self, snapshot: DaemonSnapshot) {
        let back = matches!(self.daemon_link(), DaemonLink::Lost { .. });
        let pid = snapshot.health.pid;
        let alerts = self.daemon.heard(snapshot);
        if back {
            self.notify(
                ToastSeverity::Success,
                &format!("Daemon is back (pid {pid})"),
            );
        }
        // Several at once are one message: a toast is short and they come fast.
        if let [first, others @ ..] = &alerts[..] {
            let severity = if first.critical {
                ToastSeverity::Error
            } else {
                ToastSeverity::Warning
            };
            let more = match others.len() {
                0 => String::new(),
                count => format!(" ({count} more in Governance)"),
            };
            self.notify(
                severity,
                &format!("{}: {}{more}", first.title, first.message),
            );
        }
        self.show_daemon_in_chrome();
        self.dirty = true;
    }

    /// Records that the daemon did not answer.
    pub(crate) fn daemon_missed(&mut self, why: &str) {
        let was_live = self.daemon_link().live().is_some();
        self.daemon.missed(why.to_owned());
        if was_live {
            self.notify(ToastSeverity::Error, &format!("Daemon lost: {why}"));
        }
        self.show_daemon_in_chrome();
        self.dirty = true;
    }

    /// Puts what the daemon says now into the rail and the status bar, and takes
    /// it out again when it stops saying it.
    fn show_daemon_in_chrome(&mut self) {
        if self.daemon.ledger().is_none() {
            return;
        }
        let count = |rows: usize| u32::try_from(rows).unwrap_or(u32::MAX);
        let (counts, halted) = self.daemon_link().live().map_or_else(
            || (RailCounts::default(), false),
            |daemon| {
                let counts = RailCounts {
                    positions: daemon.positions.as_ref().ok().map(|rows| count(rows.len())),
                    bots: daemon
                        .bots
                        .as_ref()
                        .ok()
                        .map(|bots| count(bots.iter().filter(|bot| is_running(bot)).count())),
                    alerts: daemon.health.alerts.as_ref().map(|rows| count(rows.len())),
                };
                let halted = daemon
                    .kill_switch
                    .as_ref()
                    .is_ok_and(|level| level != "off");
                (counts, halted)
            },
        );
        self.set_rail_counts(counts);
        self.set_halted(halted);
    }

    /// Records the engine-reported halt state.
    pub(crate) fn set_halted(&mut self, halted: bool) {
        if self.chrome.halted != halted {
            self.chrome.halted = halted;
            self.dirty = true;
        }
    }

    /// Records daemon-reported rail counters.
    pub(crate) fn set_rail_counts(&mut self, counts: RailCounts) {
        if self.chrome.counts != counts {
            self.chrome.counts = counts;
            self.dirty = true;
        }
    }

    /// Records one submitted command line in the exec log.
    pub(crate) fn log_command(&mut self, line: &str) {
        let line = line.trim().trim_start_matches(':');
        self.chrome.log.push(None, &format!(":{line}"));
    }

    /// Records one measured frame draw. Does not mark the state dirty: the
    /// next [`Self::publish_telemetry`] makes it visible. A draw slower than
    /// [`FRAME_DROP_THRESHOLD`] also increments [`Self::frame_drops`].
    pub fn record_frame_time(&mut self, elapsed: Duration) {
        self.chrome.samples.record_frame(elapsed);
        if elapsed > FRAME_DROP_THRESHOLD {
            self.frame_drops = self.frame_drops.saturating_add(1);
        }
    }

    /// Number of frames whose render took longer than 50 ms.
    #[must_use]
    pub const fn frame_drops(&self) -> u64 {
        self.frame_drops
    }

    /// Records one measured API round trip.
    pub fn record_api_latency(&mut self, elapsed: Duration) {
        self.chrome.samples.record_rtt(elapsed);
    }

    /// Publishes the measured telemetry, redrawing only if it changed and
    /// the strip is on screen.
    pub fn publish_telemetry(&mut self) {
        if self.chrome.samples.roll_second()
            && self.chrome.telemetry.visible_at(self.viewport.height)
        {
            self.dirty = true;
        }
    }

    /// Advances the toast clock by one tick.
    ///
    /// Marks the state dirty only when a toast expired, so a tick stream does
    /// not force a redraw every second by itself.
    pub(crate) fn tick_toasts(&mut self) {
        if self.toasts.tick() > 0 {
            self.dirty = true;
        }
    }

    /// Drops the oldest toast, redrawing only when one was visible.
    pub(crate) fn dismiss_toast(&mut self) {
        if self.toasts.dismiss_oldest() {
            self.dirty = true;
        }
    }

    /// Records the UTC clock rendered in the status bar.
    ///
    /// The shell injects this; nothing in the render path reads a clock.
    pub(crate) fn set_clock(&mut self, clock: UtcClock) {
        if self.status.clock == Some(clock) {
            return;
        }
        self.status.clock = Some(clock);
        self.dirty = true;
    }

    /// Records one provider's feed health.
    pub(crate) fn set_feed_health(&mut self, provider: FeedProvider, health: FeedHealth) {
        if let Some(feed) = self
            .status
            .feeds
            .iter_mut()
            .find(|feed| feed.provider == provider)
        {
            if feed.health == health {
                return;
            }
            feed.health = health;
        } else {
            self.status.feeds.push(FeedStatus { provider, health });
        }
        self.dirty = true;
    }

    /// Records that the live feed left `from` and promoted `to`.
    pub(crate) fn set_feed_failover(&mut self, from: FeedProvider, to: FeedProvider) {
        if self.status.failover == Some((from, to)) {
            return;
        }
        self.status.failover = Some((from, to));
        self.dirty = true;
    }

    /// Scrolls the help overlay, clamped to its last content line.
    pub(crate) fn scroll_help(&mut self, delta: i16) {
        let max = help::max_scroll();
        let next = if delta >= 0 {
            self.help_scroll.saturating_add(delta.unsigned_abs())
        } else {
            self.help_scroll.saturating_sub(delta.unsigned_abs())
        }
        .min(max);
        if next != self.help_scroll {
            self.help_scroll = next;
            self.dirty = true;
        }
    }

    /// Records that a request for `target` was dispatched and names it.
    ///
    /// From here on `target` waits for this request alone: whatever an earlier
    /// one still brings is out of date.
    pub(crate) fn begin_request(&mut self, target: RequestTarget) -> RequestId {
        self.data.pending_requests = self.data.pending_requests.saturating_add(1);
        self.data.request_generation = self.data.request_generation.wrapping_add(1);
        let generation = self.data.request_generation;
        self.data.awaited.insert(target, generation);
        RequestId { target, generation }
    }

    /// Whether a request for `target` is still being waited for.
    pub(crate) fn awaits(&self, target: RequestTarget) -> bool {
        self.data.awaited.contains_key(&target)
    }

    /// Stops waiting for every target `left_behind` selects, because what was
    /// asked no longer fits what is on screen.
    pub(crate) fn stop_awaiting(&mut self, left_behind: impl Fn(RequestTarget) -> bool) {
        self.data.awaited.retain(|target, _| !left_behind(*target));
    }

    /// Takes the answer to `request`, and says whether it is still wanted.
    ///
    /// A late answer is `false`. It ends its own call, so it leaves the count of
    /// calls in flight, and nothing else about it may reach the state.
    pub(crate) fn accept_answer(&mut self, request: RequestId) -> bool {
        if self.data.awaited.get(&request.target) == Some(&request.generation) {
            self.data.awaited.remove(&request.target);
            return true;
        }
        self.data.pending_requests = self.data.pending_requests.saturating_sub(1);
        self.dirty = true;
        false
    }

    /// Records that a request was answered, successfully or not.
    pub(crate) fn finish_request(&mut self, _request: RequestKind) {
        self.data.pending_requests = self.data.pending_requests.saturating_sub(1);
    }

    /// Stores a strategy listing.
    pub(crate) fn store_strategies(&mut self, strategies: Vec<StrategySummary>) {
        self.data.strategies = strategies;
        self.data.strategies_loaded = true;
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Stores one strategy's metadata.
    pub(crate) fn store_strategy(&mut self, detail: StrategyDetail) {
        self.data.strategy_detail = Some(detail);
        self.data.last_error = None;
        self.dirty = true;
    }

    /// The active runtime theme override, if the user switched themes in-session.
    #[must_use]
    pub const fn theme_override(&self) -> Option<ThemeName> {
        self.theme_override
    }

    /// The active chart rendering style for the Markets chart pane.
    #[must_use]
    pub const fn chart_style(&self) -> ChartStyle {
        self.chart_style
    }

    /// The active indicator overlay preset for the Markets chart pane.
    #[must_use]
    pub const fn overlay_preset(&self) -> OverlayPreset {
        self.overlay_preset
    }

    /// Sets the runtime theme override.
    pub(crate) fn set_theme_override(&mut self, theme: ThemeName) {
        if self.theme_override == Some(theme) {
            return;
        }
        self.theme_override = Some(theme);
        self.dirty = true;
    }

    /// The display modal's state, or `None` when the modal is closed.
    #[must_use]
    pub fn theme_modal(&self) -> Option<ThemeModalState> {
        self.theme_modal
    }

    /// Whether the `F4` display modal is on screen.
    #[must_use]
    pub const fn theme_modal_visible(&self) -> bool {
        self.theme_modal.is_some()
    }

    /// The `[KILL]` control (D-112).
    #[must_use]
    pub const fn kill(&self) -> &crate::kill::KillControl {
        &self.kill
    }

    /// Whether the kill confirmation is on screen.
    #[must_use]
    pub fn kill_confirm_visible(&self) -> bool {
        self.kill.typed().is_some()
    }

    /// Opens the kill confirmation above everything else.
    pub(crate) fn open_kill_confirm(&mut self) {
        self.help_visible = false;
        self.palette.close();
        self.command_line.close();
        self.cancel_theme_modal();
        self.kill.open();
        self.dirty = true;
    }

    /// The kill control, to change it; every change is redrawn.
    pub(crate) fn kill_mut(&mut self) -> &mut crate::kill::KillControl {
        self.dirty = true;
        &mut self.kill
    }

    /// The app's paper order ticket.
    #[must_use]
    pub const fn ticket(&self) -> &crate::ticket::TicketControl {
        &self.ticket
    }

    /// Whether the ticket takes every key.
    #[must_use]
    pub const fn order_ticket_visible(&self) -> bool {
        self.ticket.visible()
    }

    /// Opens the paper order ticket with the selected symbol pre-filled.
    pub(crate) fn open_order_ticket(&mut self, symbol: &str) {
        self.help_visible = false;
        self.palette.close();
        self.command_line.close();
        self.cancel_theme_modal();
        self.kill.close();
        self.ticket.open(symbol);
        self.dirty = true;
    }

    /// The ticket, to change it; every change is redrawn.
    pub(crate) fn ticket_mut(&mut self) -> &mut crate::ticket::TicketControl {
        self.dirty = true;
        &mut self.ticket
    }

    /// Opens the display modal, closing the other overlays.
    ///
    /// The modal captures the effective theme as `original` and the runtime
    /// override as it stands, so cancelling restores both. Opening alone changes
    /// no theme.
    pub(crate) fn open_theme_modal(&mut self) {
        if self.theme_modal.is_some() {
            return;
        }
        let previous_override = self.theme_override;
        let original = self
            .theme_override
            .unwrap_or_else(|| crate::theme::active().theme().name());
        self.help_visible = false;
        self.palette.close();
        self.command_line.close();
        self.theme_modal = Some(ThemeModalState {
            original,
            cursor: original,
            previous_override,
        });
        self.dirty = true;
    }

    /// Moves the modal cursor to `theme` and previews it immediately.
    ///
    /// Does nothing while the modal is closed.
    pub(crate) fn preview_theme(&mut self, theme: ThemeName) {
        let Some(modal) = self.theme_modal.as_mut() else {
            return;
        };
        if modal.cursor == theme {
            return;
        }
        modal.cursor = theme;
        self.set_theme_override(theme);
        self.dirty = true;
    }

    /// Keeps the previewed theme and closes the modal. Nothing is persisted.
    pub(crate) fn commit_theme_modal(&mut self) {
        if self.theme_modal.take().is_some() {
            self.dirty = true;
        }
    }

    /// Restores the theme the modal opened with and closes it.
    pub(crate) fn cancel_theme_modal(&mut self) {
        let Some(modal) = self.theme_modal.take() else {
            return;
        };
        self.theme_override = modal.previous_override;
        self.dirty = true;
    }

    /// Sets the chart rendering style.
    pub(crate) fn set_chart_style(&mut self, style: ChartStyle) {
        if self.chart_style == style {
            return;
        }
        self.chart_style = style;
        self.dirty = true;
    }

    /// Trailing bar window shown by the price matrix.
    #[must_use]
    pub const fn matrix_window(&self) -> crate::widgets::price_matrix::MatrixWindow {
        self.matrix_window
    }

    /// Whether the matrix draws its volume strip.
    #[must_use]
    pub const fn matrix_volume(&self) -> bool {
        self.matrix_volume
    }

    /// Inspected matrix column, newest when `None`.
    #[must_use]
    pub const fn matrix_cursor(&self) -> Option<usize> {
        self.matrix_cursor
    }

    /// Sets the matrix window size.
    pub(crate) fn set_matrix_window(&mut self, window: crate::widgets::price_matrix::MatrixWindow) {
        if self.matrix_window == window {
            return;
        }
        self.matrix_window = window;
        self.dirty = true;
    }

    /// Turns the matrix volume strip on or off.
    pub(crate) fn set_matrix_volume(&mut self, visible: bool) {
        if self.matrix_volume == visible {
            return;
        }
        self.matrix_volume = visible;
        self.dirty = true;
    }

    /// Moves the inspected matrix column by `delta`, clamped to the window.
    pub(crate) fn move_matrix_cursor(&mut self, delta: i32) {
        let window = self.matrix_window.bars().saturating_sub(1);
        let current = self.matrix_cursor.unwrap_or(window);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            let step = usize::try_from(delta).unwrap_or(usize::MAX);
            current.saturating_add(step).min(window)
        };
        if self.matrix_cursor == Some(next) {
            return;
        }
        self.matrix_cursor = Some(next);
        self.dirty = true;
    }

    /// Active watchlist asset-class filter.
    #[must_use]
    pub const fn watch_filter(&self) -> WatchFilter {
        self.watch_filter
    }

    /// Whether the watchlist shows starred rows only.
    #[must_use]
    pub const fn watch_stars_only(&self) -> bool {
        self.watch_stars_only
    }

    /// True when `symbol` is starred.
    #[must_use]
    pub fn is_starred(&self, symbol: &str) -> bool {
        self.watch_stars.contains(symbol)
    }

    /// Watchlist symbols after the class filter and the starred-only toggle, in
    /// display order.
    ///
    /// The Watchlist pane's selected row indexes this list, so the renderer and
    /// the Enter handler resolve a row through the same call.
    #[must_use]
    pub fn visible_watchlist(&self) -> Vec<&'static str> {
        watchlist_symbols()
            .iter()
            .copied()
            .filter(|symbol| self.watch_filter.matches(symbol))
            .filter(|symbol| !self.watch_stars_only || self.watch_stars.contains(*symbol))
            .collect()
    }

    /// Keeps the Watchlist selection inside the rows the filters leave.
    fn clamp_watch_selection(&mut self) {
        let focus = self.current_tab().focus;
        let Some(limit) = self.row_limit(focus) else {
            return;
        };
        if let Some(pane) = self.current_tab_mut().panes.get_mut(focus.index())
            && pane.selected_row.is_some_and(|row| row > limit)
        {
            pane.selected_row = Some(limit);
        }
    }

    /// Cycles the watchlist asset-class filter.
    pub(crate) fn cycle_watch_filter(&mut self) {
        let next = self.watch_filter.next();
        if self.watch_filter == next {
            return;
        }
        self.watch_filter = next;
        self.clamp_watch_selection();
        self.dirty = true;
    }

    /// Stars or unstars one watchlist symbol.
    pub(crate) fn toggle_watch_star(&mut self, symbol: &str) {
        if !self.watch_stars.remove(symbol) {
            self.watch_stars.insert(symbol.to_owned());
        }
        self.dirty = true;
    }

    /// Shows only starred rows, or every row in the active filter.
    pub(crate) fn toggle_watch_stars_only(&mut self) {
        self.watch_stars_only = !self.watch_stars_only;
        self.clamp_watch_selection();
        self.dirty = true;
    }

    /// The watchlist symbol under the focused pane's selected row.
    #[must_use]
    pub fn selected_watch_symbol(&self) -> Option<&'static str> {
        let tab = self.current_tab();
        let pane = tab.panes.get(tab.focus.index())?;
        let row = usize::from(pane.selected_row.unwrap_or(0));
        self.visible_watchlist().get(row).copied()
    }

    /// Sets the chart indicator overlay preset.
    pub(crate) fn set_overlay_preset(&mut self, preset: OverlayPreset) {
        if self.overlay_preset == preset {
            return;
        }
        self.overlay_preset = preset;
        self.dirty = true;
    }

    /// Name of the active built-in or user-saved layout profile.
    #[must_use]
    pub fn layout_preset_name(&self) -> &str {
        &self.active_layout_preset
    }

    /// User-saved custom layout profile names discovered in `layouts/`.
    #[must_use]
    pub fn saved_layouts(&self) -> &[String] {
        &self.saved_layouts
    }

    /// Applies a validated [`crate::preset::LayoutProfile`] across its workspaces
    /// and optional workspace/theme/chart/overlay preferences.
    ///
    /// # Errors
    ///
    /// Returns a readable reason if any tree inside `profile` fails validation.
    pub(crate) fn apply_layout_profile(
        &mut self,
        profile: &crate::preset::LayoutProfile,
    ) -> Result<(), String> {
        profile.validate().map_err(|err| err.to_string())?;
        let trees = profile.resolved_trees().map_err(|err| err.to_string())?;
        for (workspace, tree) in trees {
            let tab = self.workspaces[workspace.index()].active_tab_mut();
            tab.tree = tree;
            tab.zoomed = false;
            if !tab.tree.contains(tab.focus) {
                tab.focus = PaneId::new(0);
            }
        }
        if let Some(ws) = profile.workspace.as_deref().and_then(Workspace::parse_id) {
            self.workspace = ws;
        }
        if let Some(theme) = profile
            .theme
            .as_deref()
            .and_then(|value| value.parse::<ThemeName>().ok())
        {
            self.theme_override = Some(theme);
        }
        if let Some(style) = profile
            .chart_style
            .as_deref()
            .and_then(ChartStyle::parse_id)
        {
            self.chart_style = style;
        }
        if let Some(overlays) = profile
            .overlay_preset
            .as_deref()
            .and_then(OverlayPreset::parse_id)
        {
            self.overlay_preset = overlays;
        }
        self.active_layout_preset.clone_from(&profile.name);
        self.drag = None;
        self.dirty = true;
        Ok(())
    }

    /// Captures all five workspaces' current active-tab split trees and view
    /// settings into a portable [`crate::preset::LayoutProfile`].
    #[must_use]
    pub(crate) fn capture_layout_profile(&self, name: &str) -> crate::preset::LayoutProfile {
        let mut workspaces = std::collections::BTreeMap::new();
        for workspace in Workspace::ALL {
            let tree = &self.workspaces[workspace.index()].active_tab().tree;
            workspaces.insert(
                workspace.as_str().to_owned(),
                crate::preset::LayoutNodeDto::from_node(tree.root()),
            );
        }
        crate::preset::LayoutProfile {
            schema_version: crate::preset::LayoutProfile::SCHEMA_VERSION,
            name: name.to_owned(),
            description: format!("Saved layout profile '{name}'"),
            workspace: Some(self.workspace.as_str().to_owned()),
            theme: self.theme_override.map(|theme| theme.as_str().to_owned()),
            chart_style: Some(self.chart_style.as_str().to_owned()),
            overlay_preset: Some(self.overlay_preset.as_str().to_owned()),
            workspaces,
        }
    }

    /// Sets the active layout preset identifier directly (e.g. after saving).
    pub(crate) fn set_active_layout_preset(&mut self, name: String) {
        self.active_layout_preset = name;
        self.dirty = true;
    }

    /// Replaces the known custom layout names list in sorted order.
    pub(crate) fn set_saved_layouts(&mut self, mut names: Vec<String>) {
        names.sort();
        names.dedup();
        self.saved_layouts = names;
        self.dirty = true;
    }

    /// Records one newly saved custom layout name so the palette lists it.
    pub(crate) fn record_saved_layout(&mut self, name: String) {
        if !self.saved_layouts.contains(&name) {
            self.saved_layouts.push(name);
            self.saved_layouts.sort();
        }
        self.dirty = true;
    }

    /// The Strategies table's filter, sort and bar settings.
    #[must_use]
    pub const fn strategy_view(&self) -> StrategyView {
        self.data.strategy_view
    }

    /// Advances the Strategies filter: ALL, then ACTIVE, then PAUSED.
    pub(crate) fn cycle_strategy_filter(&mut self) {
        self.data.strategy_view.filter = self.data.strategy_view.filter.next();
        self.dirty = true;
    }

    /// Advances the Strategies sort key through its five values.
    pub(crate) fn cycle_strategy_sort(&mut self) {
        self.data.strategy_view.sort = self.data.strategy_view.sort.next();
        self.dirty = true;
    }

    /// Turns the Strategies ASCII bars on or off.
    pub(crate) fn toggle_strategy_bars(&mut self) {
        self.data.strategy_view.bars = !self.data.strategy_view.bars;
        self.dirty = true;
    }

    /// Stores a candle window.
    ///
    /// The indicator snapshot is *not* computed here. [`Self::begin_indicator_load`]
    /// has already dropped the previous one and marked the window as computing;
    /// the reducer's [`crate::reduce::Effect::Indicators`] job answers later
    /// through [`Self::apply_indicators`].
    pub(crate) fn store_candles(&mut self, mut candles: CandlesResponse) {
        candles.symbol = sanitize(&candles.symbol);
        self.candles_loaded = candles.candles.len();
        self.data.candles = Some(candles);
        self.data.last_error = None;
        self.dirty = true;
        self.refresh_pulse();
    }

    /// Marks a new indicator computation as in flight and returns its
    /// generation.
    ///
    /// The previous snapshot goes with the previous window: a snapshot is
    /// index-aligned to the candles it was computed from, so drawing it over a
    /// newer series would mislabel every overlay. While the job runs the status
    /// line says so — a non-blocking indicator, since the event loop and the
    /// chart keep drawing.
    pub(crate) fn begin_indicator_load(&mut self, bars: usize) -> u64 {
        self.data.indicators_generation = self.data.indicators_generation.wrapping_add(1);
        let generation = self.data.indicators_generation;
        self.data.indicators = None;
        self.data.strategy_accuracy.clear();
        self.data.indicators_loading = Some(generation);

        let shown = format!("indicators: computing {bars} bars…");
        // A newer window may have taken the banner over: keep the text it found
        // so overlapping loads cannot stack restores.
        let previous = match self.indicator_banner.take() {
            Some(mut banner) => {
                banner.shown.clone_from(&shown);
                self.status.message.clone_from(&shown);
                banner.previous
            }
            None => std::mem::replace(&mut self.status.message, shown.clone()),
        };
        self.indicator_banner = Some(IndicatorBanner { shown, previous });

        self.dirty = true;
        generation
    }

    /// Installs a finished indicator computation.
    ///
    /// Returns `false` — changing nothing — when a newer job superseded it: a
    /// stale answer must not overwrite the chart, clear the newer job's loading
    /// flag, or raise a toast about a window the operator already left.
    pub(crate) fn apply_indicators(&mut self, output: IndicatorOutput) -> bool {
        if self.data.indicators_loading != Some(output.generation) {
            return false;
        }
        self.data.indicators = output.snapshot;
        self.data.strategy_accuracy = output.accuracy;
        self.data.indicators_loading = None;
        self.finish_indicator_banner();
        self.data.last_error = None;
        self.refresh_pulse();
        self.dirty = true;
        true
    }

    /// Records that the indicator worker died for `generation`.
    ///
    /// A stale failure is ignored exactly like a stale success; the current one
    /// clears the loading flag, restores the status line and raises an error
    /// toast, so the chart can never spin on a thread that is gone.
    pub(crate) fn fail_indicators(&mut self, generation: u64, reason: &str) -> bool {
        if self.data.indicators_loading != Some(generation) {
            return false;
        }
        self.data.indicators_loading = None;
        self.finish_indicator_banner();
        self.status.message = format!("indicators failed: {reason}");
        self.notify(
            ToastSeverity::Error,
            &format!("Indicators failed: {reason}"),
        );
        self.dirty = true;
        true
    }

    /// Puts the status line back the way the running job found it.
    fn finish_indicator_banner(&mut self) {
        let Some(banner) = self.indicator_banner.take() else {
            return;
        };
        // Another writer (a health probe, a failed call) may have replaced the
        // line while the job ran. Only the text this job wrote is ours to undo.
        if self.status.message == banner.shown {
            self.status.message = banner.previous;
        }
    }

    /// Recomputes the active symbol's pulse from loaded candles, live
    /// quotes, the indicator snapshot, and the live book.
    pub(crate) fn refresh_pulse(&mut self) {
        let next = self.compute_pulse();
        if self.chrome.pulse != next {
            self.chrome.pulse = next;
            self.dirty = true;
        }
    }

    fn compute_pulse(&self) -> Option<Pulse> {
        let candles = self
            .data
            .candles
            .as_ref()
            .filter(|window| !window.candles.is_empty());
        let live = &self.data.live;
        let symbol = candles
            .map(|window| window.symbol.clone())
            .or_else(|| {
                live.quote_for(&self.data.mtf.symbol)
                    .map(|quote| quote.symbol.clone())
            })
            .or_else(|| {
                live.quotes
                    .values()
                    .next()
                    .map(|quote| quote.symbol.clone())
            })?;
        let quote = live.quote_for(&symbol);
        let closes: Vec<f64> = candles.map_or_else(Vec::new, |window| {
            let start = window.candles.len().saturating_sub(PULSE_SPARK_POINTS);
            window.candles[start..]
                .iter()
                .filter_map(|candle| price_as_f64(candle.close))
                .collect()
        });
        let last = quote.map(|quote| quote.last).or_else(|| {
            candles.and_then(|window| window.candles.last().map(|candle| candle.close))
        });
        let (change_pct, change_window) = match (last, candles) {
            (Some(last), Some(window)) => Pulse::day_reference(&window.candles)
                .map_or((None, "24h"), |(reference, label)| {
                    (Pulse::change(last, reference), label)
                }),
            (Some(_), None) => {
                let history = quote.map_or(&[][..], |quote| quote.history.as_slice());
                match (history.first(), history.last()) {
                    (Some(first), Some(latest))
                        if history.len() >= 2 && first.abs() > f64::EPSILON =>
                    {
                        (Some((latest - first) / first * 100.0), "win")
                    }
                    _ => (None, "win"),
                }
            }
            _ => (None, "24h"),
        };
        let spark = match quote {
            Some(quote) if quote.history.len() >= 2 => {
                let start = quote.history.len().saturating_sub(PULSE_SPARK_POINTS);
                quote.history[start..].to_vec()
            }
            _ => closes,
        };
        let rsi = candles
            .and(self.data.indicators.as_ref())
            .and_then(|snapshot| snapshot.rsi14.iter().rev().find_map(|value| *value));
        let bid_share = live.book_for(&symbol).and_then(|book| {
            let sum = |levels: &[BookLevel]| {
                levels
                    .iter()
                    .take(PULSE_BOOK_LEVELS)
                    .filter_map(|level| level.qty.amount().to_string().parse::<f64>().ok())
                    .sum::<f64>()
            };
            let bids = sum(&book.bids);
            let total = bids + sum(&book.asks);
            (total > 0.0).then(|| (bids / total).clamp(0.0, 1.0))
        });
        Some(Pulse {
            symbol,
            last,
            change_pct,
            change_window,
            spark,
            rsi,
            bid_share,
        })
    }

    /// Stores a completed backtest report with the bars it was made from.
    pub(crate) fn store_backtest(&mut self, mut result: BacktestResult, candles: Arc<[Candle]>) {
        result.symbol = sanitize(&result.symbol);
        self.data
            .report_request
            .clone_from(&self.data.last_backtest_request);
        self.data.coverage = self
            .data
            .report_request
            .as_ref()
            .map(|run| HistoryCoverage::of(run.start, run.end, &result));
        self.data.backtest = Some(result);
        self.data.backtest_candles = candles;
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Records the request of a freshly started backtest and drops stale
    /// research studies: their results describe the previous window and
    /// strategy, so keeping them on screen would mislead the operator.
    pub(crate) fn start_backtest(&mut self, request: BacktestRunRequest) {
        self.drop_studies();
        self.data.last_backtest_request = Some(request);
        self.data.research_tab = ResearchTab::Overview;
        self.dirty = true;
    }

    /// Goes back to the report on screen after the backtest that was to replace
    /// it failed: studies asked for meanwhile were about the failed one.
    fn abandon_backtest(&mut self) {
        self.drop_studies();
        self.data
            .last_backtest_request
            .clone_from(&self.data.report_request);
    }

    /// Drops every study, those still running included.
    fn drop_studies(&mut self) {
        self.stop_awaiting(|target| matches!(target, RequestTarget::Research(_)));
        self.data.walk_forward = None;
        self.data.cpcv = None;
        self.data.monte_carlo = None;
    }

    /// Selects one Research Report tab.
    pub(crate) fn set_research_tab(&mut self, tab: ResearchTab) {
        if self.data.research_tab != tab {
            self.data.research_tab = tab;
            self.dirty = true;
        }
    }

    /// Advances the Research Report tab, wrapping back to Overview.
    pub(crate) fn cycle_research_tab(&mut self) {
        let next = self.data.research_tab.next();
        self.set_research_tab(next);
    }

    /// Installs one completed research study. A result whose kind does not
    /// match `study` is ignored rather than stored on the wrong tab.
    pub(crate) fn store_research_result(&mut self, study: ResearchStudy, result: ResearchResult) {
        match (study, result) {
            (ResearchStudy::WalkForward, ResearchResult::WalkForward(value)) => {
                self.data.walk_forward = Some(*value);
            }
            (ResearchStudy::Cpcv, ResearchResult::Cpcv(value)) => {
                self.data.cpcv = Some(*value);
            }
            (ResearchStudy::MonteCarlo, ResearchResult::MonteCarlo(value)) => {
                self.data.monte_carlo = Some(*value);
            }
            _ => return,
        }
        self.data.research_tab = study.tab();
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Stores the result of an interactive `DuckDB` `:sql` query.
    pub(crate) fn store_sql_result(&mut self, query: String, response: SqlQueryResponse) {
        self.data.sql_result = Some(SqlResultState { query, response });
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Clears the stored `:sql` query table back to the default Report view.
    ///
    /// A query that is still running would bring the view back, so it is no
    /// longer waited for.
    pub(crate) fn clear_sql_result(&mut self) {
        self.stop_awaiting(|target| target == RequestTarget::Sql);
        if self.data.sql_result.take().is_some() {
            self.dirty = true;
        }
    }

    /// Enables or toggles the 2×2 MTF grid state.
    pub(crate) fn set_mtf_enabled(&mut self, enabled: bool) {
        if self.data.mtf.enabled != enabled {
            self.data.mtf.enabled = enabled;
            if let Some(response) = &self.data.candles {
                self.data.mtf.symbol.clone_from(&response.symbol);
            }
            self.dirty = true;
        }
    }

    /// Updates MTF symbol/timeframes and clears stale panes when switching symbols.
    pub(crate) fn configure_mtf(
        &mut self,
        symbol: Option<String>,
        timeframes: Option<[Timeframe; 4]>,
    ) {
        if let Some(symbol) = symbol {
            let symbol = sanitize(&symbol);
            if !symbol.eq_ignore_ascii_case(&self.data.mtf.symbol) {
                self.data.mtf.symbol = symbol;
                self.data.mtf.panes.clear();
                self.data.mtf.crosshair_time_ms = None;
            }
        }
        if let Some(tfs) = timeframes {
            self.data.mtf.timeframes = tfs;
        }
        self.data.mtf.enabled = true;
        self.dirty = true;
    }

    /// Stores one timeframe series loaded for the 2×2 MTF grid.
    pub(crate) fn store_mtf_candles(&mut self, mut candles: CandlesResponse) {
        candles.symbol = sanitize(&candles.symbol);
        if let Some(last) = candles.candles.last()
            && self.data.mtf.crosshair_time_ms.is_none()
        {
            self.data.mtf.crosshair_time_ms = Some(last.time.as_millisecond());
        }
        self.data.mtf.store_pane(candles);
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Steps the synchronized crosshair left or right across loaded bars.
    pub(crate) fn step_crosshair(&mut self, delta: isize) {
        let mut times = self.data.mtf.timeline_millis();
        if times.is_empty()
            && let Some(candles) = &self.data.candles
        {
            times = candles
                .candles
                .iter()
                .map(|c| c.time.as_millisecond())
                .collect();
        }
        if times.is_empty() {
            return;
        }
        let current_idx = self
            .data
            .mtf
            .crosshair_time_ms
            .and_then(|target| times.iter().rposition(|t| *t <= target))
            .unwrap_or(times.len() - 1);
        let next_idx = if delta < 0 {
            current_idx.saturating_sub(delta.unsigned_abs())
        } else {
            current_idx
                .saturating_add(delta.unsigned_abs())
                .min(times.len() - 1)
        };
        let next_ms = Some(times[next_idx]);
        if self.data.mtf.crosshair_time_ms != next_ms {
            self.data.mtf.crosshair_time_ms = next_ms;
            self.dirty = true;
        }
    }

    /// Clears the active crosshair timestamp.
    pub(crate) fn clear_crosshair(&mut self) {
        if self.data.mtf.crosshair_time_ms.take().is_some() {
            self.dirty = true;
        }
    }

    /// Marks the session as streaming live market events from `venue`.
    pub(crate) fn set_live_active(&mut self, venue: ProviderId) {
        self.data.live.active = true;
        self.data.live.venue = Some(venue);
        self.dirty = true;
    }

    /// Marks the session as the multi-venue public tape.
    pub(crate) fn set_live_tape(&mut self) {
        self.data.live.active = true;
        self.data.live.tape = true;
        self.dirty = true;
    }

    /// Applies one real-time [`MarketEvent`] to watchlist quotes, live L2 books, and closed charts.
    pub(crate) fn apply_live_event(&mut self, event: &MarketEvent) {
        self.data.live.active = true;
        self.data.live.event_count = self.data.live.event_count.saturating_add(1);
        match event {
            MarketEvent::Tick(tick) => {
                self.data.live.venue = Some(tick.venue);
                if let Some(price) = tick.last.or(tick.bid).or(tick.ask) {
                    let symbol = sanitize(&tick.symbol);
                    record_live_price(
                        &mut self.data.live,
                        &symbol,
                        tick.venue,
                        price,
                        tick.bid,
                        tick.ask,
                        tick.open_24h,
                    );
                }
            }
            MarketEvent::Trade(trade) => {
                self.data.live.venue = Some(trade.venue);
                let symbol = sanitize(&trade.symbol);
                record_live_price(
                    &mut self.data.live,
                    &symbol,
                    trade.venue,
                    trade.price,
                    None,
                    None,
                    None,
                );
            }
            MarketEvent::BookSnapshot(snapshot) => {
                self.data.live.venue = Some(snapshot.venue);
                let symbol = sanitize(&snapshot.symbol);
                live_book(&mut self.data.live.books, &symbol, snapshot.venue)
                    .apply_snapshot(snapshot);
            }
            MarketEvent::BookDelta(delta) => {
                self.data.live.venue = Some(delta.venue);
                let symbol = sanitize(&delta.symbol);
                let book = live_book(&mut self.data.live.books, &symbol, delta.venue);
                // A delta needs a baseline. After a promotion the ladder is
                // empty until the new venue's snapshot lands, so dropping the
                // delta here is the only way two tapes' levels stay apart.
                if book.has_baseline() {
                    book.apply_delta(delta);
                }
            }
            MarketEvent::Bar(bar) => {
                self.data.live.venue = Some(bar.venue);
                let symbol = sanitize(&bar.symbol);
                record_live_price(
                    &mut self.data.live,
                    &symbol,
                    bar.venue,
                    bar.close,
                    None,
                    None,
                    None,
                );
                append_live_bar(
                    &mut self.data.candles,
                    &mut self.candles_loaded,
                    &mut self.data.indicators,
                    &mut self.data.mtf,
                    bar,
                );
            }
            _ => {}
        }
        self.chrome.samples.record_live_event();
        self.refresh_pulse();
        self.dirty = true;
    }

    /// Records a failed request in the status line and as an error toast.
    pub(crate) fn fail_request(&mut self, request: RequestKind, reason: &str) {
        self.data.last_error = Some(reason.to_owned());
        self.data.pending_requests = self.data.pending_requests.saturating_sub(1);
        if matches!(request, RequestKind::Backtest) {
            self.abandon_backtest();
        }
        if matches!(request, RequestKind::Health) {
            self.status.set_offline(reason);
        } else {
            self.status.message = format!("{} failed: {reason}", request.label());
        }
        self.notify(ToastSeverity::Error, reason);
        self.dirty = true;
    }

    /// The active tab of the active workspace.
    fn current_tab(&self) -> &TabState {
        self.workspaces[self.workspace.index()].active_tab()
    }

    /// Mutable active tab of the active workspace.
    fn current_tab_mut(&mut self) -> &mut TabState {
        self.workspaces[self.workspace.index()].active_tab_mut()
    }

    /// Switches workspace. Each workspace keeps its own tabs, layouts, and
    /// focus, so returning to one restores it.
    pub(crate) fn set_workspace(&mut self, workspace: Workspace) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.drag = None;
        self.dirty = true;
    }

    /// Moves focus to the next pane, wrapping at the end.
    pub(crate) fn focus_next(&mut self) {
        let tab = self.current_tab_mut();
        let count = tab.panes.len();
        if count == 0 {
            return;
        }
        tab.focus = PaneId::new((tab.focus.index() + 1) % count);
        self.dirty = true;
    }

    /// Moves focus to the previous pane, wrapping at the start.
    pub(crate) fn focus_previous(&mut self) {
        let tab = self.current_tab_mut();
        let count = tab.panes.len();
        if count == 0 {
            return;
        }
        let index = if tab.focus.index() == 0 {
            count - 1
        } else {
            tab.focus.index() - 1
        };
        tab.focus = PaneId::new(index);
        self.dirty = true;
    }

    /// Focuses one pane when it exists in the active tab.
    pub(crate) fn focus_pane(&mut self, pane: PaneId) {
        if !self.current_tab().tree.contains(pane) || self.current_tab().focus == pane {
            return;
        }
        self.current_tab_mut().focus = pane;
        self.dirty = true;
    }

    /// Focuses the pane whose title matches `title`, case-insensitively.
    ///
    /// Returns `false` when no pane in the active tab has that title.
    pub(crate) fn focus_pane_by_title(&mut self, title: &str) -> bool {
        let Some(pane) = self
            .current_tab()
            .panes
            .iter()
            .find(|pane| pane.title.eq_ignore_ascii_case(title.trim()))
            .map(|pane| pane.id)
        else {
            return false;
        };
        self.focus_pane(pane);
        true
    }

    /// Opens the command palette, closing the other modal surfaces.
    pub(crate) fn open_palette(&mut self) {
        self.help_visible = false;
        self.cancel_theme_modal();
        self.command_line.close();
        self.palette.open();
        self.dirty = true;
    }

    /// Closes the command palette.
    pub(crate) fn close_palette(&mut self) {
        if !self.palette.is_open() {
            return;
        }
        self.palette.close();
        self.dirty = true;
    }

    /// Opens the `:` command line, closing the other modal surfaces.
    pub(crate) fn open_command_line(&mut self) {
        self.help_visible = false;
        self.cancel_theme_modal();
        self.palette.close();
        self.command_line.open();
        self.dirty = true;
    }

    /// Closes the `:` command line.
    pub(crate) fn close_command_line(&mut self) {
        if !self.command_line.is_open() {
            return;
        }
        self.command_line.close();
        self.dirty = true;
    }

    /// Moves focus to the nearest pane in `direction`, if one exists.
    ///
    /// Uses the unzoomed tree so navigation still works while zoomed; the new
    /// focused pane is then shown full-area.
    pub(crate) fn focus_direction(&mut self, direction: Direction) {
        let tab = self.current_tab();
        let geometry = tab.tree.geometry(self.frame_regions().body, None);
        if let Some(neighbor) = geometry.neighbor(tab.focus, direction) {
            self.focus_pane(neighbor);
        }
    }

    /// Toggles zoom of the focused pane.
    pub(crate) fn toggle_zoom(&mut self) {
        let tab = self.current_tab_mut();
        tab.zoomed = !tab.zoomed;
        self.drag = None;
        self.dirty = true;
    }

    /// Swaps the focused pane with the next pane in identity order.
    pub(crate) fn swap_next(&mut self) {
        let tab = self.current_tab_mut();
        let count = tab.panes.len();
        if count < 2 {
            return;
        }
        let next = PaneId::new((tab.focus.index() + 1) % count);
        if tab.tree.swap(tab.focus, next) {
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Moves the focused pane one position toward `direction`.
    pub(crate) fn move_focused(&mut self, direction: Direction) {
        let tab = self.current_tab();
        let geometry = tab.tree.geometry(self.frame_regions().body, None);
        let Some(neighbor) = geometry.neighbor(tab.focus, direction) else {
            return;
        };
        let tab = self.current_tab_mut();
        if tab.tree.swap(tab.focus, neighbor) {
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Resizes the nearest split of the focused pane on the direction's axis.
    ///
    /// A no-op while zoomed, because no boundary is visible.
    pub(crate) fn resize_focused(&mut self, direction: Direction) {
        let tab = self.current_tab_mut();
        if tab.zoomed {
            return;
        }
        if tab.tree.resize_focused(tab.focus, direction) {
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Activates the next tab, wrapping at the end.
    pub(crate) fn next_tab(&mut self) {
        let state = &mut self.workspaces[self.workspace.index()];
        if state.tabs.len() < 2 {
            return;
        }
        state.active = (state.active + 1) % state.tabs.len();
        self.drag = None;
        self.dirty = true;
    }

    /// Activates the previous tab, wrapping at the start.
    pub(crate) fn previous_tab(&mut self) {
        let state = &mut self.workspaces[self.workspace.index()];
        if state.tabs.len() < 2 {
            return;
        }
        state.active = if state.active == 0 {
            state.tabs.len() - 1
        } else {
            state.active - 1
        };
        self.drag = None;
        self.dirty = true;
    }

    /// Opens a new tab cloned from the active one, with pane zero focused.
    pub(crate) fn new_tab(&mut self) {
        let state = &mut self.workspaces[self.workspace.index()];
        let mut tab = state.active_tab().clone();
        tab.name = (state.tabs.len() + 1).to_string();
        tab.focus = PaneId::new(0);
        tab.zoomed = false;
        state.tabs.push(tab);
        state.active = state.tabs.len() - 1;
        self.drag = None;
        self.dirty = true;
    }

    /// Scrolls one pane by `delta` rows, clamped at zero.
    ///
    /// The watchlist cursor rides the viewport top, so a page key or wheel tick
    /// moves the window and the highlight points at the first row it shows.
    /// Every other pane scrolls its own viewport and nothing else.
    pub(crate) fn scroll_pane(&mut self, pane: PaneId, delta: i16) {
        let limit = self.row_limit(pane);
        let changed = {
            let tab = self.current_tab_mut();
            let Some(state) = tab.panes.get_mut(pane.index()) else {
                return;
            };
            let next = if delta >= 0 {
                state.scroll.saturating_add(delta.unsigned_abs())
            } else {
                state.scroll.saturating_sub(delta.unsigned_abs())
            };
            let next = limit.map_or(next, |limit| next.min(limit));
            let watchlist = state.title == WATCHLIST_TITLE;
            let changed = next != state.scroll || (watchlist && state.selected_row != Some(next));
            state.scroll = next;
            if watchlist {
                state.selected_row = Some(next);
            }
            changed
        };
        if changed {
            self.dirty = true;
        }
    }

    /// Highest row `pane` can select, when the app owns that pane's rows.
    ///
    /// Only the Markets watchlist qualifies: every other pane's selected row is
    /// a best-effort index into its own rendering.
    fn row_limit(&self, pane: PaneId) -> Option<u16> {
        let state = self.current_tab().panes.get(pane.index())?;
        if state.title != WATCHLIST_TITLE {
            return None;
        }
        let last = self.visible_watchlist().len().saturating_sub(1);
        Some(u16::try_from(last).unwrap_or(u16::MAX))
    }

    /// Scrolls the focused pane by `delta` rows.
    pub(crate) fn scroll_focused(&mut self, delta: i16) {
        let focus = self.current_tab().focus;
        self.scroll_pane(focus, delta);
    }

    /// Moves the selected row of the focused pane by `delta` rows.
    pub(crate) fn select_row(&mut self, delta: i16) {
        let limit = self.row_limit(self.current_tab().focus);
        let changed = {
            let tab = self.current_tab_mut();
            let Some(pane) = tab.panes.get_mut(tab.focus.index()) else {
                return;
            };
            let current = pane.selected_row.unwrap_or(0);
            let next = if delta >= 0 {
                current.saturating_add(delta.unsigned_abs())
            } else {
                current.saturating_sub(delta.unsigned_abs())
            };
            let next = limit.map_or(next, |limit| next.min(limit));
            let changed = pane.selected_row != Some(next);
            pane.selected_row = Some(next);
            changed
        };
        if changed {
            self.dirty = true;
        }
    }

    /// Scrolls the pane under a cell, without changing focus.
    pub(crate) fn scroll_at(&mut self, column: u16, row: u16, delta: i16) {
        if let Some(Hit::Pane { pane, .. }) = self.hit_test(column, row) {
            self.scroll_pane(pane, delta);
        }
    }

    /// Handles a left-button press: focus the pane and select its row, or
    /// begin dragging a divider.
    pub(crate) fn mouse_down(&mut self, column: u16, row: u16) {
        match self.hit_test(column, row) {
            Some(Hit::Divider { split, axis }) => {
                let geometry = self.geometry();
                if let Some(divider) = geometry
                    .dividers
                    .iter()
                    .find(|divider| divider.split == split)
                {
                    self.drag = Some(SplitDrag {
                        split,
                        axis,
                        outer: divider.outer,
                    });
                    self.dirty = true;
                }
            }
            Some(Hit::Pane {
                pane,
                row: pane_row,
            }) => {
                self.drag = None;
                self.focus_pane(pane);
                if let Some(state) = self.current_tab_mut().panes.get_mut(pane.index()) {
                    state.selected_row = Some(pane_row);
                }
                self.dirty = true;
            }
            None => {}
        }
    }

    /// Handles a drag: when a divider is held, its ratio follows the cursor.
    pub(crate) fn mouse_drag(&mut self, column: u16, row: u16) {
        let Some(drag) = self.drag else {
            return;
        };
        let (offset, length) = match drag.axis {
            Axis::Horizontal => (column.saturating_sub(drag.outer.x), drag.outer.width),
            Axis::Vertical => (row.saturating_sub(drag.outer.y), drag.outer.height),
        };
        if length == 0 {
            return;
        }
        let ratio = u32::from(offset) * 1000 / u32::from(length);
        let ratio = u16::try_from(ratio).unwrap_or(MAX_RATIO);
        self.current_tab_mut().tree.set_ratio(drag.split, ratio);
        self.dirty = true;
    }

    /// Handles a left-button release, ending any split drag.
    pub(crate) fn mouse_up(&mut self) {
        if self.drag.take().is_some() {
            self.dirty = true;
        }
    }

    /// Records an explicit terminal resize.
    pub(crate) fn resize_to(&mut self, width: u16, height: u16) {
        self.set_viewport(Viewport::new(width, height));
    }

    /// Shows or hides the help overlay.
    ///
    /// Opening always starts at the top, so `F1` is a predictable "show me the
    /// keys" gesture no matter where a previous visit scrolled to.
    pub(crate) fn set_help_visible(&mut self, visible: bool) {
        if self.help_visible == visible {
            return;
        }
        self.help_visible = visible;
        if visible {
            self.help_scroll = 0;
        }
        self.dirty = true;
    }

    /// Stops the event loop.
    pub(crate) fn stop(&mut self) {
        self.running = false;
        self.dirty = true;
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns the live book for `symbol`, replacing a ladder that another venue
/// left behind so a promotion never merges two tapes' levels.
fn live_book<'a>(
    books: &'a mut BTreeMap<String, LiveOrderBook>,
    symbol: &str,
    venue: ProviderId,
) -> &'a mut LiveOrderBook {
    let book = books
        .entry(symbol.to_owned())
        .or_insert_with(|| LiveOrderBook::empty(symbol, venue));
    if book.venue != venue {
        *book = LiveOrderBook::empty(symbol, venue);
    }
    book
}

/// Updates a watchlist live quote entry with an observed exact price.
fn record_live_price(
    live: &mut LiveMarketState,
    symbol: &str,
    venue: ProviderId,
    last: Price,
    bid: Option<Price>,
    ask: Option<Price>,
    open_24h: Option<Price>,
) {
    let price_f = last.amount().to_string().parse::<f64>().unwrap_or(0.0);
    if let Some(entry) = live.quotes.get_mut(symbol) {
        if entry.last != last {
            entry.prev = Some(entry.last);
        }
        entry.last = last;
        if bid.is_some() {
            entry.bid = bid;
        }
        if ask.is_some() {
            entry.ask = ask;
        }
        entry.venue = venue;
        if open_24h.is_some() {
            entry.open_24h = open_24h;
        }
        if entry.history.len() >= MAX_LIVE_SPARK_POINTS {
            entry.history.remove(0);
        }
        entry.history.push(price_f);
    } else {
        live.quotes.insert(
            symbol.to_owned(),
            LiveQuote {
                symbol: symbol.to_owned(),
                venue,
                last,
                bid,
                ask,
                prev: None,
                open_24h,
                history: vec![price_f],
            },
        );
        live.by_lower
            .insert(symbol.to_lowercase(), symbol.to_owned());
        live.by_base.insert(base_of(symbol), symbol.to_owned());
    }
}

/// The base asset of `symbol`, lowercased: `btc` for `BTC/USD`.
fn base_of(symbol: &str) -> String {
    symbol.split('/').next().unwrap_or(symbol).to_lowercase()
}

/// Evicts the oldest candles of a live series beyond its retention cap.
///
/// The cap is `max(loaded_candles, MAX_LIVE_SERIES_BARS)`: history explicitly
/// loaded from the store is never trimmed below the number of bars requested,
/// and live growth above it is bounded so a long session cannot grow without
/// limit.
fn trim_live_series(candles: &mut Vec<Candle>, loaded_candles: usize) {
    let cap = loaded_candles.max(MAX_LIVE_SERIES_BARS);
    if candles.len() > cap {
        let excess = candles.len() - cap;
        candles.drain(0..excess);
    }
}

/// Appends or updates a closed live bar into the active chart or MTF pane.
///
/// A bar is only merged into a series from the same symbol, timeframe, and
/// venue: splicing another venue's bars into a loaded series would draw a price
/// move that never traded. A series with no venue yet adopts the bar's.
fn append_live_bar(
    candles_slot: &mut Option<CandlesResponse>,
    candles_loaded: &mut usize,
    indicators_slot: &mut Option<IndicatorSnapshot>,
    mtf: &mut MtfGridState,
    bar: &Bar,
) {
    let candle = Candle {
        time: bar.open_time,
        open: bar.open,
        high: bar.high,
        low: bar.low,
        close: bar.close,
        volume: bar.volume,
        trades: bar.trades,
    };

    let symbol = sanitize(&bar.symbol);
    if let Some(response) = candles_slot.as_mut() {
        if response.symbol.eq_ignore_ascii_case(&symbol)
            && response.timeframe == bar.timeframe
            && response.venue.is_none_or(|venue| venue == bar.venue)
        {
            if let Some(existing) = response.candles.iter_mut().find(|c| c.time == candle.time) {
                *existing = candle;
            } else {
                response.candles.push(candle);
                trim_live_series(&mut response.candles, *candles_loaded);
            }
            *indicators_slot = Some(IndicatorSnapshot::from_candles(&response.candles));
        }
    } else {
        let candles = vec![candle];
        *candles_loaded = 1;
        *indicators_slot = Some(IndicatorSnapshot::from_candles(&candles));
        *candles_slot = Some(CandlesResponse {
            symbol: symbol.clone(),
            timeframe: bar.timeframe,
            venue: Some(bar.venue),
            candles,
        });
    }

    if mtf.symbol.eq_ignore_ascii_case(&symbol)
        && let Some(pane) = mtf
            .panes
            .iter_mut()
            .find(|pane| pane.timeframe == bar.timeframe)
    {
        if let Some(existing) = pane
            .response
            .candles
            .iter_mut()
            .find(|c| c.time == candle.time)
        {
            *existing = candle;
        } else {
            pane.response.candles.push(candle);
            trim_live_series(&mut pane.response.candles, pane.loaded_candles);
        }
        pane.indicators = Some(IndicatorSnapshot::from_candles(&pane.response.candles));
    }
}

/// Builds the placeholder pane list for one workspace.
fn panes_for(workspace: Workspace) -> Vec<PaneState> {
    workspace
        .panes()
        .iter()
        .enumerate()
        .map(|(index, title)| PaneState {
            id: PaneId::new(index),
            title,
            scroll: 0,
            selected_row: None,
            chart_scale: ChartScale::ONE,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn every_workspace_has_its_placeholders_and_wraps() {
        let mut seen = Vec::new();
        let mut workspace = Workspace::Research;
        for _ in 0..Workspace::ALL.len() {
            let expected = if workspace == Workspace::Markets {
                5
            } else {
                3
            };
            assert_eq!(workspace.panes().len(), expected);
            seen.push(workspace);
            workspace = workspace.next();
        }
        assert_eq!(seen, Workspace::ALL);
        assert_eq!(workspace, Workspace::Research, "next wraps");

        for workspace in Workspace::ALL {
            assert_eq!(workspace.next().previous(), workspace);
            assert_eq!(workspace.previous().next(), workspace);
            assert_eq!(Workspace::ALL[workspace.index()], workspace);
        }
    }

    #[test]
    fn a_new_state_is_dirty_and_offline_until_health_arrives() {
        let mut state = AppState::new();
        assert!(state.is_dirty());
        assert!(state.is_running());
        assert_eq!(state.workspace(), Workspace::Research);
        assert_eq!(state.focus(), PaneId::new(0));
        assert_eq!(state.panes().len(), 3);
        assert_eq!(state.tab_count(), 1);
        assert_eq!(state.active_tab(), 0);
        assert_eq!(state.tab_name(), "main");
        assert_eq!(state.viewport(), Viewport::default());
        assert_eq!(state.status().connection, ConnectionState::Offline);

        state.mark_clean();
        assert!(!state.is_dirty());
        state.mark_dirty();
        assert!(state.is_dirty());
    }

    #[test]
    fn the_default_geometry_follows_the_stored_viewport() {
        let mut state = AppState::new();
        assert_eq!(state.frame_regions().body, Rect::new(5, 1, 75, 22));
        assert_eq!(state.geometry().panes.len(), 3);

        state.set_viewport(Viewport::new(200, 60));
        // 200×60: the labelled rail (20 cols) and the telemetry strip (row 1)
        // are on by default; the body keeps every other cell.
        assert_eq!(state.frame_regions().body, Rect::new(20, 2, 180, 57));
        assert_eq!(
            state.frame_regions().telemetry,
            Some(Rect::new(0, 1, 200, 1))
        );
    }

    #[test]
    fn a_ladder_left_by_the_old_venue_is_not_merged_with_the_new_one() {
        let mut state = AppState::new();
        let at = Timestamp::from_millisecond(1_800_000_000_000).expect("timestamp");
        let level = |price: &str, qty: &str| {
            BookLevel::new(
                price.parse::<Price>().expect("price"),
                qty.parse::<ap_core::Qty>().expect("qty"),
            )
        };
        state.apply_live_event(&MarketEvent::BookSnapshot(BookSnapshot::new(
            "BTC/USD",
            ProviderId::Hyperliquid,
            vec![level("60000", "1")],
            vec![level("60001", "1")],
            Some(at),
            at,
            Some(7),
        )));
        let book = &state.data.live.books["BTC/USD"];
        assert_eq!(book.venue, ProviderId::Hyperliquid);
        assert_eq!(book.sequence, Some(7));

        // A delta from another tape arrives after the promotion. It must not
        // land on the old venue's ladder: the levels are reset, the delta is
        // dropped until the promoted venue sends its own snapshot.
        state.apply_live_event(&MarketEvent::BookDelta(BookDelta {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            bids: vec![level("59999", "2")],
            asks: Vec::new(),
            venue_time: Some(at),
            received_at: at,
            sequence: Some(8),
        }));
        let book = &state.data.live.books["BTC/USD"];
        assert_eq!(book.venue, ProviderId::Kraken);
        assert!(
            book.bids.is_empty() && book.asks.is_empty(),
            "the outgoing venue's levels must not survive a promotion"
        );
    }

    /// Kraken maintains a fixed number of levels a side and does not say when one
    /// drops out of them. What has dropped out may be canceled without a word.
    #[test]
    fn a_level_the_venue_no_longer_maintains_leaves_the_ladder() {
        let at = Timestamp::from_millisecond(1_800_000_000_000).expect("timestamp");
        let levels = |prices: &[(&str, &str)]| -> Vec<BookLevel> {
            prices
                .iter()
                .map(|(price, qty)| {
                    BookLevel::new(
                        price.parse::<Price>().expect("price"),
                        qty.parse::<ap_core::Qty>().expect("qty"),
                    )
                })
                .collect()
        };
        let delta = |bids: &[(&str, &str)], asks: &[(&str, &str)]| {
            MarketEvent::BookDelta(BookDelta {
                symbol: "BTC/USD".to_owned(),
                venue: ProviderId::Kraken,
                bids: levels(bids),
                asks: levels(asks),
                venue_time: Some(at),
                received_at: at,
                sequence: None,
            })
        };
        let mut state = AppState::new();
        state.apply_live_event(&MarketEvent::BookSnapshot(BookSnapshot::new(
            "BTC/USD",
            ProviderId::Kraken,
            levels(&[("99", "1"), ("98", "1")]),
            levels(&[("101", "1"), ("102", "1")]),
            Some(at),
            at,
            None,
        )));
        // A closer ask pushes 102 out of the two levels.
        state.apply_live_event(&delta(&[], &[("100", "1")]));
        // The price rises past it. Kraken removes what it still maintains.
        state.apply_live_event(&delta(
            &[("103", "1"), ("102.5", "1")],
            &[("100", "0"), ("101", "0"), ("104", "1"), ("105", "1")],
        ));

        let book = &state.data.live.books["BTC/USD"];
        let prices = |side: &[BookLevel]| -> Vec<String> {
            side.iter().map(|level| level.price.to_string()).collect()
        };
        assert_eq!(prices(&book.asks), ["104", "105"]);
        assert_eq!(prices(&book.bids), ["103", "102.5"]);
        assert!(book.spread().is_some(), "a book is never crossed");
    }

    #[test]
    fn the_view_scale_belongs_to_the_pane_that_was_scaled() {
        let mut state = AppState::new();
        let chart = ChartScale::snap(15);
        assert!(state.set_chart_scale(chart));
        assert_eq!(state.chart_scale(), chart);
        assert!(
            !state.set_chart_scale(chart),
            "setting the same scale is a no-op"
        );

        state.focus_next();
        assert_ne!(
            state.chart_scale(),
            chart,
            "the next pane keeps its own scale"
        );
        assert_eq!(state.chart_scale(), ChartScale::ONE);

        state.focus_previous();
        assert_eq!(
            state.chart_scale(),
            chart,
            "coming back finds the scale where it was left"
        );
    }

    #[test]
    fn the_watchlist_covers_the_generated_universe_row_for_row() {
        let rows = watchlist_symbols();
        assert_eq!(
            rows.len(),
            ap_data::UNIVERSE.len() + 1,
            "XAU/USD is the only headline row the venue tables do not carry"
        );
        assert_eq!(&rows[..WATCHLIST_HEAD.len()], &WATCHLIST_HEAD);
        let unique: std::collections::BTreeSet<&&str> = rows.iter().collect();
        assert_eq!(unique.len(), rows.len(), "a symbol is listed twice");
        for entry in ap_data::UNIVERSE {
            assert!(
                unique.contains(&&entry.symbol),
                "{} is in the universe but not the watchlist",
                entry.symbol
            );
        }
    }

    #[test]
    fn a_live_append_keeps_loaded_history_and_bounds_growth() {
        fn series(len: usize) -> Vec<Candle> {
            (0..len)
                .map(|index| Candle {
                    time: Timestamp::from_millisecond(i64::try_from(index).unwrap() * 60_000)
                        .unwrap(),
                    open: Price::try_from("100").unwrap(),
                    high: Price::try_from("100").unwrap(),
                    low: Price::try_from("100").unwrap(),
                    close: Price::try_from("100").unwrap(),
                    volume: "1".parse().unwrap(),
                    trades: Some(1),
                })
                .collect()
        }

        // An explicitly loaded 720-bar window survives a live append whole.
        let mut candles = series(721);
        trim_live_series(&mut candles, 720);
        assert_eq!(candles.len(), 721, "loaded history must not be trimmed");

        // A short load may grow up to the named live cap, and no further.
        let mut candles = series(MAX_LIVE_SERIES_BARS + 7);
        trim_live_series(&mut candles, 3);
        assert_eq!(candles.len(), MAX_LIVE_SERIES_BARS);
        assert_eq!(
            candles.first().map(|candle| candle.time.as_millisecond()),
            Some(7 * 60_000),
            "the oldest bars beyond the cap were evicted"
        );

        // History loaded above the cap is never trimmed below its loaded length.
        let loaded = MAX_LIVE_SERIES_BARS + 500;
        let mut candles = series(loaded + 1);
        trim_live_series(&mut candles, loaded);
        assert_eq!(candles.len(), loaded);
    }
}
