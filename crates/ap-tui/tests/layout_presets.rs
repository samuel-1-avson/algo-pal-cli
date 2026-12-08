//! Named layout presets and per-workspace TOML profile persistence tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ap_tui::cmdline::parse as parse_cmdline;
use ap_tui::keymap::action_for_key;
use ap_tui::{
    Action, AppState, ChartStyle, ColorCapability, Direction, Effect, LayoutCommand, LayoutNodeDto,
    LayoutPreset, LayoutProfile, OverlayPreset, PresetError, ResolveOptions, Theme, ThemeName,
    Workspace, execute_layout_effect_in_dir, layouts_dir_with, list_profiles_in_dir,
    load_profile_from_dir, palette_entries, palette_filtered, reduce, render_with_theme,
    resolve as resolve_theme, save_profile_to_dir,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

struct TempLayoutsDir {
    path: PathBuf,
}

impl TempLayoutsDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("ap_tui_{prefix}_{pid}_{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp layout dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempLayoutsDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn frozen_now() -> Timestamp {
    "2026-12-08T00:00:00Z"
        .parse::<Timestamp>()
        .expect("valid timestamp")
}

#[test]
fn all_builtin_presets_solve_gap_free_and_render_with_and_without_color() {
    let dark = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    );
    let no_color = resolve_theme(
        Theme::builtin(ThemeName::Cyber),
        ResolveOptions::new(true, ColorCapability::TrueColor),
    );

    for preset in LayoutPreset::ALL {
        let profile = preset.profile();
        let toml_text = profile.to_toml().expect("preset serializes to TOML");
        let parsed = LayoutProfile::from_toml(&toml_text).expect("preset parses cleanly");
        assert_eq!(parsed, profile, "TOML roundtrip drifted for {preset:?}");

        let mut state = AppState::new();
        let _ = reduce(&mut state, Action::ApplyLayoutPreset(preset));
        assert_eq!(state.layout_preset_name(), preset.as_str());

        for workspace in Workspace::ALL {
            let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
            for (width, height) in [(80_u16, 24_u16), (200_u16, 60_u16)] {
                let _ = reduce(&mut state, Action::ResizeTo { width, height });
                let body = state.frame_regions().body;
                let geometry = state.geometry();

                assert_eq!(geometry.panes.len(), workspace.panes().len());
                let total_cells: u32 = geometry
                    .panes
                    .iter()
                    .map(|rect| u32::from(rect.area.width) * u32::from(rect.area.height))
                    .sum();
                assert_eq!(
                    total_cells,
                    u32::from(body.width) * u32::from(body.height),
                    "gap/overlap in {preset:?}/{workspace:?} at {width}x{height}"
                );
                for (i, a) in geometry.panes.iter().enumerate() {
                    for b in geometry.panes.iter().skip(i + 1) {
                        assert!(
                            a.area.intersection(b.area).is_empty(),
                            "overlapping panes in {preset:?}/{workspace:?}: {:?} vs {:?}",
                            a.area,
                            b.area
                        );
                    }
                }

                let mut term_color =
                    Terminal::new(TestBackend::new(width, height)).expect("color terminal");
                term_color
                    .draw(|frame| render_with_theme(frame, &state, &dark))
                    .expect("truecolor draw");

                let mut term_plain =
                    Terminal::new(TestBackend::new(width, height)).expect("no_color terminal");
                term_plain
                    .draw(|frame| render_with_theme(frame, &state, &no_color))
                    .expect("no_color draw");
                for (idx, cell) in term_plain.backend().buffer().content.iter().enumerate() {
                    assert_eq!(
                        cell.fg,
                        Color::Reset,
                        "{preset:?}/{workspace:?} {width}x{height} cell {idx} leaked fg"
                    );
                    assert_eq!(
                        cell.bg,
                        Color::Reset,
                        "{preset:?}/{workspace:?} {width}x{height} cell {idx} leaked bg"
                    );
                }
            }
        }
    }
}

#[test]
fn cycling_layout_presets_and_keymap_binding_work_deterministically() {
    assert_eq!(
        action_for_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)),
        Some(Action::CycleLayoutPreset)
    );
    assert_eq!(
        action_for_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
        Some(Action::CopyFocused),
        "`y` copies the focused view (UI-T08)"
    );

    let mut state = AppState::new();
    assert_eq!(state.layout_preset_name(), "default");

    let expected = [
        (LayoutPreset::Scalping, Workspace::Markets),
        (LayoutPreset::Swing, Workspace::Markets),
        (LayoutPreset::QuantLab, Workspace::Research),
        (LayoutPreset::OpsMonitor, Workspace::Governance),
        (LayoutPreset::Default, Workspace::Governance),
    ];
    for (preset, expected_ws) in expected {
        let effects = reduce(&mut state, Action::CycleLayoutPreset);
        assert!(effects.is_empty(), "builtin preset cycle must be pure");
        assert_eq!(state.layout_preset_name(), preset.as_str());
        assert_eq!(state.workspace(), expected_ws);
    }
}

#[test]
fn layout_command_line_grammar_and_errors_parse_cleanly() {
    assert_eq!(
        parse_cmdline(":layout").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Cycle)
    );
    assert_eq!(
        parse_cmdline(":profile next").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Cycle)
    );
    assert_eq!(
        parse_cmdline(":layout reset").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Preset(LayoutPreset::Default))
    );
    assert_eq!(
        parse_cmdline(":layout scalping").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Preset(LayoutPreset::Scalping))
    );
    assert_eq!(
        parse_cmdline(":layout quant-lab").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Preset(LayoutPreset::QuantLab))
    );
    assert_eq!(
        parse_cmdline(":layout list").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::List)
    );
    assert_eq!(
        parse_cmdline(":layout save my_setup").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Save("my_setup".to_owned()))
    );
    assert_eq!(
        parse_cmdline(":layout load my_setup").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Load("my_setup".to_owned()))
    );
    assert_eq!(
        parse_cmdline(":layout my_setup").unwrap(),
        ap_tui::Command::Layout(LayoutCommand::Load("my_setup".to_owned()))
    );

    assert!(parse_cmdline(":layout save ../bad").is_err());
    assert!(parse_cmdline(":layout save").is_err());
    assert!(parse_cmdline(":layout save a b").is_err());
    assert!(parse_cmdline(":layout load a/b").is_err());
}

#[test]
fn layout_profiles_save_overwrite_list_and_restore_end_to_end() {
    let dir = TempLayoutsDir::new("roundtrip");
    let now = frozen_now();

    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SetTheme(ThemeName::Amber));
    let _ = reduce(&mut state, Action::SetChartStyle(ChartStyle::BrailleArea));
    let _ = reduce(&mut state, Action::SetOverlays(OverlayPreset::FullSuite));
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Execution));
    let _ = reduce(&mut state, Action::ResizePane(Direction::Right));
    let modified_ratio = state.layout().ratio_of(ap_tui::SplitId::new(0)).unwrap();

    // Save via command line -> Effect::SaveLayoutProfile -> disk -> LayoutProfileSaved
    let save_effects = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: "layout save morning_desk".to_owned(),
            now,
        },
    );
    assert_eq!(save_effects.len(), 1);
    assert!(matches!(save_effects[0], Effect::SaveLayoutProfile(_)));

    let saved_action = execute_layout_effect_in_dir(dir.path(), &save_effects[0])
        .expect("save effect returns action");
    assert!(matches!(saved_action, Action::LayoutProfileSaved { .. }));
    let _ = reduce(&mut state, saved_action);
    assert_eq!(state.layout_preset_name(), "morning_desk");
    assert!(state.saved_layouts().contains(&"morning_desk".to_owned()));

    // Verify list sees morning_desk
    let listed = list_profiles_in_dir(dir.path()).expect("list profiles");
    assert_eq!(listed, vec!["morning_desk".to_owned()]);

    // Verify overwrite works cleanly on the same name
    let _ = reduce(&mut state, Action::ResizePane(Direction::Right));
    let updated_ratio = state.layout().ratio_of(ap_tui::SplitId::new(0)).unwrap();
    assert_ne!(updated_ratio, modified_ratio);
    let profile2 = LayoutProfile {
        ..LayoutPreset::Default.profile()
    };
    assert!(matches!(
        save_profile_to_dir(dir.path(), &profile2),
        Err(PresetError::ReservedName(_))
    ));
    let overwrite_effects = reduce(&mut state, Action::SaveLayoutProfile("morning_desk".into()));
    let saved_again = execute_layout_effect_in_dir(dir.path(), &overwrite_effects[0]).unwrap();
    let _ = reduce(&mut state, saved_again);

    // Switch to a fresh default state and restore morning_desk from disk
    let mut fresh = AppState::new();
    let list_effects = reduce(&mut fresh, Action::ListLayoutProfiles);
    let listed_action = execute_layout_effect_in_dir(dir.path(), &list_effects[0]).unwrap();
    let _ = reduce(&mut fresh, listed_action);
    assert_eq!(fresh.saved_layouts(), &["morning_desk".to_owned()]);

    let load_effects = reduce(&mut fresh, Action::LoadLayoutProfile("morning_desk".into()));
    assert_eq!(
        load_effects,
        vec![Effect::LoadLayoutProfile("morning_desk".into())]
    );
    let loaded_action = execute_layout_effect_in_dir(dir.path(), &load_effects[0]).unwrap();
    let _ = reduce(&mut fresh, loaded_action);

    assert_eq!(fresh.workspace(), Workspace::Execution);
    assert_eq!(fresh.theme_override(), Some(ThemeName::Amber));
    assert_eq!(fresh.chart_style(), ChartStyle::BrailleArea);
    assert_eq!(fresh.overlay_preset(), OverlayPreset::FullSuite);
    assert_eq!(fresh.layout_preset_name(), "morning_desk");
    assert_eq!(
        fresh.layout().ratio_of(ap_tui::SplitId::new(0)),
        Some(updated_ratio)
    );
}

#[test]
fn invalid_names_schemas_ratios_and_panes_fail_closed() {
    let dir = TempLayoutsDir::new("validation");

    // Path traversal & bad characters rejected cleanly
    for bad in ["", "../escape", "sub/dir", "a\\b", "with space", "dot.name"] {
        let mut state = AppState::new();
        let effects = reduce(&mut state, Action::SaveLayoutProfile(bad.to_owned()));
        assert!(effects.is_empty(), "bad name `{bad}` must not emit I/O");
        assert!(load_profile_from_dir(dir.path(), bad).is_err());
    }

    // Overwriting built-in names via SaveLayoutProfile is blocked
    let mut state = AppState::new();
    let effects = reduce(&mut state, Action::SaveLayoutProfile("scalping".into()));
    assert!(effects.is_empty());

    // Bad schema version
    let bad_schema = r#"
schema_version = 99
name = "custom"

[workspaces.research]
axis = "horizontal"
ratio = 500
first = { pane = 0 }
second = { axis = "vertical", ratio = 500, first = { pane = 1 }, second = { pane = 2 } }
"#;
    assert!(matches!(
        LayoutProfile::from_toml(bad_schema),
        Err(PresetError::InvalidProfile(_))
    ));

    // Ratio below MIN_RATIO
    let bad_ratio = r#"
schema_version = 1
name = "custom"

[workspaces.research]
axis = "horizontal"
ratio = 50
first = { pane = 0 }
second = { axis = "vertical", ratio = 500, first = { pane = 1 }, second = { pane = 2 } }
"#;
    assert!(matches!(
        LayoutProfile::from_toml(bad_ratio),
        Err(PresetError::InvalidProfile(_))
    ));

    // Duplicate PaneId
    let dup_pane = r#"
schema_version = 1
name = "custom"

[workspaces.research]
axis = "horizontal"
ratio = 500
first = { pane = 0 }
second = { axis = "vertical", ratio = 500, first = { pane = 0 }, second = { pane = 2 } }
"#;
    assert!(matches!(
        LayoutProfile::from_toml(dup_pane),
        Err(PresetError::InvalidProfile(_))
    ));

    // Verify LayoutNodeDto::from_node preserves valid bounds and splits
    let mut prof = LayoutPreset::Scalping.profile();
    prof.name = "valid_custom".to_owned();
    let written = save_profile_to_dir(dir.path(), &prof).expect("valid custom saves");
    assert!(written.ends_with("valid_custom.toml"));
    let reloaded = load_profile_from_dir(dir.path(), "valid_custom").expect("valid custom loads");
    assert_eq!(reloaded.workspaces, prof.workspaces);
    assert!(matches!(
        LayoutNodeDto::Pane { pane: 0 }.into_node(),
        Ok(ap_tui::LayoutNode::Pane(_))
    ));
}

#[test]
fn layouts_dir_respects_config_override_and_palette_exposes_layouts() {
    let custom = layouts_dir_with(|key| {
        (key == "ALGOPAL_CONFIG_DIR").then(|| OsString::from("/tmp/algopal-custom"))
    })
    .expect("override resolves");
    assert_eq!(custom, PathBuf::from("/tmp/algopal-custom").join("layouts"));

    let mut state = AppState::new();
    let entries = palette_entries(&state);
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.group == "Layouts")
            .count(),
        5,
        "all 5 built-in presets appear in Layouts group"
    );

    // Selecting "ema" in the palette still ranks EMA strategy #1
    let _ = reduce(&mut state, Action::OpenPalette);
    for ch in "ema".chars() {
        let _ = reduce(&mut state, Action::PaletteInput(ch));
    }
    let filtered = palette_filtered(&state);
    assert!(!filtered.is_empty());
    assert!(
        filtered[0].label.contains("EMA"),
        "expected EMA strategy first, got {:?}",
        filtered[0].label
    );
}
