//! Theme porting, resolution, accessibility, and plain-output tests.
//!
//! These exercise the real TOML files under `crates/ap-tui/themes/`, not a
//! hand-maintained copy, so a palette edit that misses a slot or drifts from
//! the web reference fails here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use ap_tui::{
    Action, AppState, ColorCapability, ColorRole, ImageProtocol, Movement, NO_COLOR_ENV,
    ResolveOptions, ResolvedTheme, Rgb, Theme, ThemeError, ThemeName, ToastSeverity, Viewport,
    Workspace, detect_color_capability, detect_image_protocol, no_color_requested, plain_requested,
    reduce, render_plain, render_with_theme, resolve as resolve_theme, surfaces_for,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Style};

/// Builds an environment lookup from a fixed pair list.
fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |key| {
        pairs
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_owned())
    }
}

/// Reads every TOML theme file from the crate's `themes/` directory.
fn theme_files() -> Vec<PathBuf> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
    let mut files: Vec<PathBuf> = fs::read_dir(&directory)
        .expect("themes directory exists")
        .map(|entry| entry.expect("readable directory entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == std::ffi::OsStr::new("toml"))
        })
        .collect();
    files.sort();
    files
}

/// Parses all theme files, asserting the file name matches the theme name.
fn parsed_theme_files() -> Vec<Theme> {
    let files = theme_files();
    assert_eq!(files.len(), ThemeName::ALL.len(), "eight theme files");
    let mut themes = Vec::with_capacity(files.len());
    for path in files {
        let source = fs::read_to_string(&path).expect("theme file is readable");
        let theme = Theme::from_toml(&source).expect("theme file parses");
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("theme file has a UTF-8 stem");
        assert_eq!(
            theme.name(),
            ThemeName::from_str(stem).expect("file stem is a theme name"),
            "{} must declare its own name",
            path.display()
        );
        themes.push(theme);
    }
    themes
}

/// Asserts one theme's full ported palette.
fn assert_palette(name: ThemeName, expected: [&str; 11]) {
    let theme = Theme::builtin(name);
    for (role, expected) in ColorRole::ALL.iter().zip(expected) {
        assert_eq!(
            theme.get(*role).to_hex(),
            expected,
            "{name} slot {} drifted from the web reference",
            role.key()
        );
    }
}

#[test]
fn all_eight_theme_files_parse_with_every_semantic_slot() {
    let themes = parsed_theme_files();
    Theme::validate(&themes).expect("theme names are unique");

    let names: BTreeSet<ThemeName> = themes.iter().map(Theme::name).collect();
    assert_eq!(names.len(), ThemeName::ALL.len());
    for name in ThemeName::ALL {
        assert!(names.contains(&name), "{name} is missing");
        let theme = Theme::builtin(name);
        assert_eq!(
            theme,
            &Theme::from_toml(
                &fs::read_to_string(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("themes")
                        .join(format!("{name}.toml"))
                )
                .expect("embedded theme is on disk")
            )
            .expect("embedded theme parses")
        );
        for role in ColorRole::ALL {
            assert_eq!(theme.get(role), theme.palette().get(role));
        }
    }
}

#[test]
fn the_ported_palettes_match_the_web_reference_exactly() {
    assert_palette(
        ThemeName::Obsidian,
        [
            "#08090c", "#d8dee9", "#7c879c", "#10b981", "#22c55e", "#ef4444", "#f59e0b", "#ef4444",
            "#1e2432", "#10b981", "#0a3029",
        ],
    );
    assert_palette(
        ThemeName::Alabaster,
        [
            "#f6f7f9", "#1e293b", "#64748b", "#0f172a", "#059669", "#dc2626", "#d97706", "#dc2626",
            "#e2e6ef", "#0f172a", "#d6d8dc",
        ],
    );
    assert_palette(
        ThemeName::Amber,
        [
            "#070604", "#ffb000", "#9e7428", "#ff8c00", "#2ee66b", "#ff4a4a", "#ffcc00", "#ff4a4a",
            "#362710", "#ff8c00", "#3e2b03",
        ],
    );
    assert_palette(
        ThemeName::Green,
        [
            "#030905", "#33ff66", "#248a41", "#00e676", "#4aff80", "#ff5252", "#ffd740", "#ff5252",
            "#174023", "#00e676", "#0d3a18",
        ],
    );
    assert_palette(
        ThemeName::Mono,
        [
            "#060606", "#e2e2e2", "#8a8a8a", "#ffffff", "#34d399", "#f87171", "#fbbf24", "#f87171",
            "#2a2a2a", "#ffffff", "#383838",
        ],
    );
    assert_palette(
        ThemeName::Dos,
        [
            "#000042", "#e8eefc", "#8ca4e8", "#55ffff", "#55ff55", "#ff5555", "#ffff55", "#ff5555",
            "#3b55cc", "#55ffff", "#143d6f",
        ],
    );
    assert_palette(
        ThemeName::Cyber,
        [
            "#04070d", "#66e0ff", "#4b89a6", "#ffb84d", "#2ee6a6", "#ff4d6d", "#ffc857", "#ff4d6d",
            "#1b3659", "#ffb84d", "#1a3742",
        ],
    );
    assert_palette(
        ThemeName::Contrast,
        [
            "#000000", "#ffffff", "#c2c2c2", "#ffff00", "#00ff66", "#ff3333", "#ffff00", "#ff3333",
            "#767676", "#ffff00", "#4d4d00",
        ],
    );
}

#[test]
fn theme_names_round_trip_and_unknown_names_fail() {
    for name in ThemeName::ALL {
        assert_eq!(ThemeName::ALL[name.index()], name);
        assert_eq!(ThemeName::from_str(name.as_str()).ok(), Some(name));
        assert_eq!(
            ThemeName::from_str(&name.as_str().to_ascii_uppercase()).ok(),
            Some(name)
        );
    }
    assert!(
        ThemeName::from_str("")
            .unwrap_err()
            .to_string()
            .contains("unknown")
    );
}

#[test]
fn malformed_theme_documents_are_rejected() {
    let source = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("themes")
            .join("obsidian.toml"),
    )
    .expect("obsidian theme exists");

    let missing = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("warn ="))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(matches!(
        Theme::from_toml(&missing),
        Err(ThemeError::Toml(_))
    ));

    let unknown = format!("{source}\nunknown_slot = \"#000000\"\n");
    assert!(matches!(
        Theme::from_toml(&unknown),
        Err(ThemeError::Toml(_))
    ));

    let invalid = source.replace("bg = \"#08090c\"", "bg = \"not-a-colour\"");
    match Theme::from_toml(&invalid) {
        Err(ThemeError::Colour { slot, .. }) => assert_eq!(slot, "bg"),
        other => panic!("expected an invalid-colour error, got {other:?}"),
    }
}

#[test]
fn duplicate_theme_names_are_rejected() {
    let obsidian = Theme::builtin(ThemeName::Obsidian).clone();
    let error = Theme::validate(&[obsidian.clone(), obsidian]).unwrap_err();
    assert!(matches!(
        error,
        ThemeError::DuplicateName(ThemeName::Obsidian)
    ));
}

#[test]
fn truecolor_resolution_keeps_the_exact_reference_colours() {
    let theme = Theme::builtin(ThemeName::Obsidian);
    let resolved = resolve_theme(
        theme,
        ResolveOptions::new(false, ColorCapability::TrueColor),
    );

    assert!(resolved.colors_enabled());
    assert_eq!(resolved.capability(), ColorCapability::TrueColor);
    assert_eq!(
        resolved.color(ColorRole::Accent),
        Some(Color::Rgb(0x10, 0xb9, 0x81))
    );
    assert_eq!(
        resolved.style(ColorRole::Up),
        Style::default().fg(Color::Rgb(0x22, 0xc5, 0x5e))
    );
    assert_eq!(
        resolved.selection_style(),
        Style::default()
            .fg(Color::Rgb(0xd8, 0xde, 0xe9))
            .bg(Color::Rgb(0x0a, 0x30, 0x29))
    );
}

#[test]
fn truecolor_degrades_to_256_then_16_colours() {
    let theme = Theme::builtin(ThemeName::Cyber);

    let ansi256 = resolve_theme(theme, ResolveOptions::new(false, ColorCapability::Ansi256));
    assert!(matches!(
        ansi256.color(ColorRole::Accent),
        Some(Color::Indexed(_))
    ));

    let ansi16 = resolve_theme(theme, ResolveOptions::new(false, ColorCapability::Ansi16));
    for role in ColorRole::ALL {
        let color = ansi16
            .color(role)
            .expect("16-colour terminal still has colour");
        assert!(
            !matches!(color, Color::Rgb(..) | Color::Indexed(_) | Color::Reset),
            "{role:?} was not degraded to a basic ANSI colour: {color:?}"
        );
    }
}

#[test]
fn no_color_strips_styles_but_keeps_non_colour_signals() {
    let theme = Theme::builtin(ThemeName::Contrast);
    let resolved = resolve_theme(theme, ResolveOptions::new(true, ColorCapability::TrueColor));

    assert!(!resolved.colors_enabled());
    assert_eq!(resolved.color(ColorRole::Accent), None);
    assert_eq!(resolved.style(ColorRole::Up), Style::default());
    assert_eq!(resolved.selection_style(), Style::default());

    assert_eq!(Movement::Up.glyph(), "▲");
    assert_eq!(Movement::Down.glyph(), "▼");
    assert_eq!(Movement::Up.sign(), "+");
    assert_eq!(Movement::Down.sign(), "-");
    assert_ne!(Movement::Up.glyph(), Movement::Down.glyph());
    assert_ne!(Movement::Up.sign(), Movement::Down.sign());
    assert_eq!(Movement::Up.role(), ColorRole::Up);
    assert_eq!(Movement::Down.role(), ColorRole::Down);
    assert_eq!(resolved.movement_style(Movement::Up), Style::default());

    let monochrome = resolve_theme(
        theme,
        ResolveOptions::new(false, ColorCapability::Monochrome),
    );
    assert!(!monochrome.colors_enabled());
}

#[test]
fn no_color_uses_the_no_color_org_presence_rule() {
    assert!(!no_color_requested(None));
    assert!(!no_color_requested(Some("")));
    assert!(no_color_requested(Some("0")));
    assert!(no_color_requested(Some("1")));
    assert!(no_color_requested(Some("anything")));
}

#[test]
fn colour_capability_detection_covers_modern_terminals_and_dumb_ones() {
    assert_eq!(
        detect_color_capability(vars(&[(NO_COLOR_ENV, "1"), ("COLORTERM", "truecolor")])),
        ColorCapability::Monochrome
    );
    assert_eq!(
        detect_color_capability(vars(&[("COLORTERM", "24bit")])),
        ColorCapability::TrueColor
    );
    assert_eq!(
        detect_color_capability(vars(&[("WT_SESSION", "abc")])),
        ColorCapability::TrueColor
    );
    assert_eq!(
        detect_color_capability(vars(&[("TERM", "xterm-256color")])),
        ColorCapability::Ansi256
    );
    assert_eq!(
        detect_color_capability(vars(&[("TERM", "xterm")])),
        ColorCapability::Ansi16
    );
    assert_eq!(
        detect_color_capability(vars(&[("TERM", "dumb")])),
        ColorCapability::Monochrome
    );
    assert_eq!(
        detect_color_capability(vars(&[("TERM", "screen-256color"), ("NO_COLOR", "")])),
        ColorCapability::Ansi256
    );
    assert_eq!(
        detect_color_capability(vars(&[("TERM_PROGRAM", "WezTerm")])),
        ColorCapability::TrueColor
    );
}

#[test]
fn rgb_parsing_rejects_alpha_and_short_forms() {
    assert_eq!(Rgb::from_hex("#10b981"), Some(Rgb::new(0x10, 0xb9, 0x81)));
    assert_eq!(Rgb::from_hex("10B981"), Some(Rgb::new(0x10, 0xb9, 0x81)));
    assert_eq!(Rgb::from_hex("#10b98"), None);
    assert_eq!(Rgb::from_hex("#10b981ff"), None);
    assert_eq!(Rgb::from_hex("#gggggg"), None);
    assert_eq!(Rgb::new(0x10, 0xb9, 0x81).to_hex(), "#10b981");

    let grey = Rgb::new(0x80, 0x80, 0x80).to_ansi256();
    assert!(grey >= 232, "greys use the dedicated ramp");
    assert!(Rgb::new(0xff, 0x00, 0x00).to_ansi256() >= 16);
}

#[test]
fn image_protocol_detection_falls_back_to_text() {
    assert_eq!(
        detect_image_protocol(vars(&[("KITTY_WINDOW_ID", "1")])),
        ImageProtocol::Kitty
    );
    assert_eq!(
        detect_image_protocol(vars(&[("TERM_PROGRAM", "iTerm.app")])),
        ImageProtocol::Iterm2
    );
    assert_eq!(
        detect_image_protocol(vars(&[("TERM", "foot")])),
        ImageProtocol::Sixel
    );
    assert_eq!(
        detect_image_protocol(vars(&[("TERM", "xterm-256color")])),
        ImageProtocol::None
    );
    assert!(ImageProtocol::Kitty.supports_images());
    assert!(!ImageProtocol::None.supports_images());
}

#[test]
fn plain_mode_is_linear_and_has_no_box_drawing_or_ansi() {
    let state = AppState::new();
    let text = render_plain(&state);

    assert!(text.contains("QUANT//OS"), "{text}");
    assert!(text.contains("PAPER"), "{text}");
    assert!(text.contains("Workspace: Research"), "{text}");
    assert!(
        text.contains("> Backtest"),
        "focused pane is marked: {text}"
    );
    assert!(text.contains("Strategy Lab"), "{text}");
    assert!(text.contains("Report"), "{text}");
    assert!(!text.contains('\u{1b}'), "no ANSI escapes");
    assert!(
        text.chars()
            .all(|character| !matches!(character, '\u{2500}'..='\u{259f}')),
        "no box-drawing or block characters:\n{text}"
    );
    assert!(text.lines().count() >= 8);
}

#[test]
fn plain_mode_reflects_modal_state_and_sanitises_messages() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::ToggleHelp);
    state.report_offline("wire ─ down\nrestart");

    let text = render_plain(&state);
    assert!(text.contains("Help overlay: open"), "{text}");
    assert!(text.contains("wire - down restart"), "{text}");
}

#[test]
fn plain_mode_parsing_accepts_the_cli_spellings() {
    assert!(plain_requested(Some("1")));
    assert!(plain_requested(Some("true")));
    assert!(plain_requested(Some("yes")));
    assert!(!plain_requested(Some("0")));
    assert!(!plain_requested(Some("false")));
    assert!(!plain_requested(Some("off")));
    assert!(!plain_requested(Some("")));
    assert!(!plain_requested(None));
}

/// Draws one frame with an explicit resolved theme.
fn draw(state: &AppState, theme: &ResolvedTheme) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
    terminal
        .draw(|frame| render_with_theme(frame, state, theme))
        .expect("frame renders");
    terminal
}

#[test]
fn themed_rendering_uses_focus_and_border_roles() {
    let state = AppState::new();
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    );
    let terminal = draw(&state, &theme);
    let buffer = terminal.backend().buffer();
    let geometry = state.geometry();

    let focus = Color::Rgb(0x10, 0xb9, 0x81);
    let border = Color::Rgb(0x1e, 0x24, 0x32);

    for rect in &geometry.panes {
        let cell = &buffer[(rect.area.x, rect.area.y)];
        let expected = if rect.pane == state.focus() {
            focus
        } else {
            border
        };
        assert_eq!(
            cell.fg, expected,
            "pane {:?} used the wrong border role",
            rect.pane
        );
    }
}

#[test]
fn no_color_rendering_resets_every_cell() {
    let state = AppState::new();
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Amber),
        ResolveOptions::new(true, ColorCapability::TrueColor),
    );
    let terminal = draw(&state, &theme);
    let buffer = terminal.backend().buffer();

    assert!(!theme.colors_enabled());
    for (index, cell) in buffer.content.iter().enumerate() {
        assert_eq!(cell.fg, Color::Reset, "cell {index} kept a foreground");
        assert_eq!(cell.bg, Color::Reset, "cell {index} kept a background");
    }
}

#[test]
fn surface_tokens_and_runtime_theme_switching_work_across_all_eight_themes() {
    let base_theme = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    );
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::ResizeTo {
            width: 120,
            height: 36,
        },
    );

    for name in ThemeName::ALL {
        let palette = Theme::builtin(name);
        let tokens = surfaces_for(name);
        if name != ThemeName::Contrast {
            assert_ne!(palette.get(ColorRole::Bg), tokens.surface);
        }
        assert_ne!(tokens.surface, tokens.surface_alt);
        assert_ne!(tokens.fg_bright, palette.get(ColorRole::Bg));

        let _ = reduce(&mut state, Action::SetTheme(name));
        assert_eq!(state.theme_override(), Some(name));

        let terminal = draw(&state, &base_theme);
        let expected_focus = Color::Rgb(
            palette.get(ColorRole::Focus).r,
            palette.get(ColorRole::Focus).g,
            palette.get(ColorRole::Focus).b,
        );
        let rect = state.geometry().panes[0].area;
        assert_eq!(
            terminal.backend().buffer()[(rect.x, rect.y)].fg,
            expected_focus,
            "runtime theme override {name:?} did not change border focus color"
        );
    }

    let _ = reduce(&mut state, Action::CycleTheme);
    assert_eq!(state.theme_override(), Some(ThemeName::ALL[0]));
}

#[test]
fn no_color_strips_all_fg_and_bg_across_workspaces_and_overlays() {
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Cyber),
        ResolveOptions::new(true, ColorCapability::TrueColor),
    );
    assert!(!theme.colors_enabled());

    for workspace in Workspace::ALL {
        let mut state = AppState::new();
        let _ = reduce(
            &mut state,
            Action::ResizeTo {
                width: 120,
                height: 36,
            },
        );
        let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
        let _ = reduce(
            &mut state,
            Action::Notify {
                severity: ToastSeverity::Warning,
                message: "paper mode".to_owned(),
            },
        );

        for overlay in [None, Some(Action::OpenPalette), Some(Action::ToggleHelp)] {
            let mut copy = state.clone();
            if let Some(action) = overlay {
                let _ = reduce(&mut copy, action);
            }
            let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("test terminal");
            terminal
                .draw(|frame| {
                    let _ = Viewport::new(120, 36);
                    render_with_theme(frame, &copy, &theme);
                })
                .expect("draw succeeds");
            for (idx, cell) in terminal.backend().buffer().content.iter().enumerate() {
                assert_eq!(
                    cell.fg,
                    Color::Reset,
                    "{workspace:?} cell {idx} leaked fg color"
                );
                assert_eq!(
                    cell.bg,
                    Color::Reset,
                    "{workspace:?} cell {idx} leaked bg color"
                );
            }
        }
    }
}
