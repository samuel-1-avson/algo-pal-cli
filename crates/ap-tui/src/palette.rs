//! The fuzzy command palette (`Ctrl+K`).
//!
//! The palette is a pure projection of [`AppState`]: its entries are rebuilt
//! from the current workspaces, panes, and the frozen strategy registry, then
//! ranked with `nucleo-matcher`. No entry performs I/O; selecting one returns
//! an [`Action`] for the reducer.
//!
//! Keeping the entries in this module rather than in `render` means the same
//! ranking is used by the keyboard path, the renderer, and the tests. The
//! palette is intentionally modal: while it is open, printable keys edit the
//! query instead of triggering vim navigation.

// The module is named after its central type.
#![allow(clippy::module_name_repetitions)]

use std::cmp::Reverse;

use ap_strategy::{StrategyId, StrategyRegistry};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::action::Action;
use crate::preset::LayoutPreset;
use crate::state::{AppState, Workspace};
use crate::theme::ThemeName;

/// One selectable palette row.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Section heading shown above the first row of a group.
    pub group: &'static str,
    /// Primary label.
    pub label: String,
    /// Secondary, dimmer explanation.
    pub detail: String,
    /// Text searched by the fuzzy matcher.
    search: String,
    /// Action run when the row is accepted.
    action: Action,
}

impl Entry {
    fn new(
        group: &'static str,
        label: impl Into<String>,
        detail: impl Into<String>,
        action: Action,
    ) -> Self {
        let label = label.into();
        let detail = detail.into();
        let search = format!("{group} {label} {detail}");
        Self {
            group,
            label,
            detail,
            search,
            action,
        }
    }

    /// The action this row runs.
    #[must_use]
    pub fn action(&self) -> &Action {
        &self.action
    }
}

/// Palette query and selection state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PaletteState {
    open: bool,
    query: String,
    selected: usize,
}

impl PaletteState {
    /// Whether the palette is on screen.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// The current fuzzy query.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The selected row index after filtering.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    pub(crate) fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    pub(crate) fn input(&mut self, character: char) {
        if character.is_control() {
            return;
        }
        self.query.push(character);
        self.selected = 0;
    }

    pub(crate) fn backspace(&mut self) {
        self.query.pop();
        self.selected = 0;
    }

    pub(crate) fn set_selected(&mut self, selected: usize) {
        self.selected = selected;
    }
}

/// Every palette entry, before filtering.
///
/// Workspaces and panes come first because they are the most frequent jumps;
/// all 14 built-in strategies are included even before the strategy list has
/// been fetched, so the palette can never present the web reference's
/// eight-of-fourteen subset.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn entries(state: &AppState) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(5 + state.panes().len() + 8 + StrategyId::ALL.len());

    for workspace in Workspace::ALL {
        entries.push(Entry::new(
            "Workspaces",
            workspace.label(),
            format!("Switch to the {} workspace", workspace.label()),
            Action::SelectWorkspace(workspace),
        ));
    }

    for pane in state.panes() {
        entries.push(Entry::new(
            "Panes",
            pane.title(),
            "Focus this pane",
            Action::FocusPane(pane.id),
        ));
    }

    for (label, detail, action) in [
        ("Help", "Show the keyboard reference", Action::ToggleHelp),
        (
            "Refresh health",
            "Probe the data endpoint again",
            Action::RefreshHealth,
        ),
        (
            "Load strategies",
            "Refresh the built-in strategy registry",
            Action::LoadStrategies,
        ),
        ("New tab", "Clone the active tab", Action::NewTab),
        ("Next tab", "Activate the next tab", Action::NextTab),
        ("Previous tab", "Activate the previous tab", Action::PrevTab),
        ("Zoom pane", "Toggle full-body zoom", Action::ToggleZoom),
        (
            "Wider columns",
            "Step the chart scale up (1 -> 2 -> 5 -> 15 -> 60 bars)",
            Action::StepChartScale(1),
        ),
        (
            "Narrower columns",
            "Step the chart scale down (60 -> 15 -> 5 -> 2 -> 1 bars)",
            Action::StepChartScale(-1),
        ),
        ("Swap pane", "Swap with the next pane", Action::SwapPaneNext),
        (
            "Command line",
            "Type a `:` command with CLI syntax",
            Action::OpenCommandLine,
        ),
        (
            "Cycle chart style",
            "Switch HD Candle, Heikin-Ashi, Braille Line/Area, Classic ASCII",
            Action::CycleChartStyle,
        ),
        (
            "Cycle chart overlays",
            "Switch Trend, Bands+VWAP, Full Suite, or Clean chart overlays",
            Action::CycleOverlays,
        ),
        (
            "Cycle theme",
            "Rotate through the 8 built-in terminal themes",
            Action::CycleTheme,
        ),
        (
            "Cycle layout preset",
            "Rotate Default Hero, Scalping, Swing, Quant Lab, Ops Monitor",
            Action::CycleLayoutPreset,
        ),
        (
            "Toggle MTF 2x2 grid",
            "Link 1m / 15m / 1h / 4h charts with synchronized crosshair",
            Action::ToggleMtfGrid,
        ),
        (
            "Run DuckDB SQL inventory",
            "Inspect local Parquet candles table in Research Report",
            Action::RunSql {
                query: crate::cmdline::DEFAULT_SQL_INVENTORY_QUERY.to_owned(),
                request: Box::new(ap_api::SqlQueryRequest::new(
                    crate::cmdline::DEFAULT_SQL_INVENTORY_QUERY,
                )),
            },
        ),
        (
            "Display modal",
            "Theme, display toggles, and venue clock (F4)",
            Action::OpenThemeModal,
        ),
        (
            "Save theme",
            "Write the current theme to tui.toml (:theme save)",
            Action::SaveTheme,
        ),
        (
            "Copy focused view",
            "Copy the chart, report, or exec log as plain ASCII (y)",
            Action::CopyFocused,
        ),
        (
            "Export tearsheet",
            "Write the last backtest as a self-contained HTML tearsheet (F7)",
            Action::ExportTearsheet,
        ),
    ] {
        entries.push(Entry::new("Actions", label, detail, action));
    }

    for id in StrategyId::ALL {
        let definition = StrategyRegistry::definition(id);
        entries.push(Entry::new(
            "Strategies",
            definition.name,
            format!("{} · load strategy metadata", definition.category.as_str()),
            Action::OpenStrategy(id),
        ));
    }

    for preset in LayoutPreset::ALL {
        entries.push(Entry::new(
            "Layouts",
            preset.label(),
            preset.description(),
            Action::ApplyLayoutPreset(preset),
        ));
    }

    for saved in state.saved_layouts() {
        entries.push(Entry::new(
            "Layouts",
            saved,
            format!("Load saved layout profile `{saved}`"),
            Action::LoadLayoutProfile(saved.clone()),
        ));
    }

    for theme in ThemeName::ALL {
        entries.push(Entry::new(
            "Themes",
            theme.label(),
            format!("Switch palette to {}", theme.as_str()),
            Action::SetTheme(theme),
        ));
    }

    entries
}

/// Entries matching the current query, best match first.
///
/// An empty query keeps the curated order; otherwise the query is parsed as a
/// nucleo pattern (case-insensitive, Unicode-normalized) and scored against
/// the group, label, and detail.
#[must_use]
pub fn filtered(state: &AppState) -> Vec<Entry> {
    let entries = entries(state);
    let query = state.palette().query().trim();
    if query.is_empty() {
        return entries;
    }

    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut scored: Vec<(u32, Entry)> = Vec::new();
    let mut buffer = Vec::new();
    for entry in entries {
        if let Some(base) = pattern.score(Utf32Str::new(&entry.search, &mut buffer), &mut matcher) {
            let label_bonus = pattern
                .score(Utf32Str::new(&entry.label, &mut buffer), &mut matcher)
                .unwrap_or(0);
            let combined = base.saturating_add(label_bonus);
            scored.push((combined, entry));
        }
    }
    scored.sort_by_key(|(score, _)| Reverse(*score));
    scored.into_iter().map(|(_, entry)| entry).collect()
}

/// The currently selected entry, if the filtered list is non-empty.
#[must_use]
pub fn selected(state: &AppState) -> Option<Entry> {
    let entries = filtered(state);
    let index = state
        .palette()
        .selected()
        .min(entries.len().saturating_sub(1));
    entries.get(index).cloned()
}

/// The action of the selected entry, if any.
#[must_use]
pub fn selected_action(state: &AppState) -> Option<Action> {
    selected(state).map(|entry| entry.action)
}

/// Clamps the selection after the query changed.
pub(crate) fn clamp_selection(state: &mut AppState) {
    let count = filtered(state).len();
    let selected = if count == 0 {
        0
    } else {
        state.palette().selected().min(count - 1)
    };
    state.palette_mut().set_selected(selected);
    state.mark_dirty();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{entries, filtered, selected, selected_action};
    use crate::action::Action;
    use crate::state::AppState;
    use ap_strategy::StrategyId;

    #[test]
    fn every_built_in_strategy_is_present() {
        let state = AppState::new();
        let strategies: Vec<_> = entries(&state)
            .into_iter()
            .filter(|entry| entry.group == "Strategies")
            .collect();
        assert_eq!(strategies.len(), StrategyId::ALL.len());
        for id in StrategyId::ALL {
            assert!(
                strategies
                    .iter()
                    .any(|entry| entry.action() == &Action::OpenStrategy(id)),
                "missing strategy {id:?}"
            );
        }
    }

    #[test]
    fn empty_query_keeps_workspaces_before_strategies() {
        let state = AppState::new();
        let filtered = filtered(&state);
        assert_eq!(filtered.first().unwrap().group, "Workspaces");
        assert!(filtered.iter().any(|entry| entry.group == "Strategies"));
    }

    #[test]
    fn fuzzy_query_ranks_the_matching_strategy_first() {
        let mut state = AppState::new();
        state.open_palette();
        state.palette_mut().input('e');
        state.palette_mut().input('m');
        state.palette_mut().input('a');
        let filtered = filtered(&state);
        assert!(!filtered.is_empty());
        assert!(
            filtered[0].label.contains("EMA"),
            "expected the EMA strategy first, got {:?}",
            filtered[0].label
        );
    }

    #[test]
    fn selection_is_bounded_and_wraps_through_the_reducer() {
        let mut state = AppState::new();
        state.open_palette();
        let count = filtered(&state).len();
        state.palette_mut().set_selected(count + 5);
        super::clamp_selection(&mut state);
        assert!(state.palette().selected() < count);
        assert!(selected(&state).is_some());
        assert!(selected_action(&state).is_some());
    }
}
