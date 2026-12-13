//! UI-M1 shell chrome: status bar, venue clock, telemetry strip, labelled
//! rail, `quant@os:~$` footer, block-clock header, and the `NO_COLOR` /
//! strict-ASCII / no-clip guarantees across the whole size range.
//!
//! Snapshots pin the frames at the plan's three acceptance sizes (80×24,
//! 120×36, 160×48). The instant is frozen on a regular NYSE session so the
//! venue clock, session tag, and countdown are deterministic.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::time::Duration;

use ap_api::{CandlesResponse, HealthResponse};
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_tui::{
    Action, AppState, ChromeHit, ColorCapability, FeedHealth, FeedProvider, RailCounts, RailMode,
    ResolveOptions, ResolvedTheme, TelemetryMode, Theme, ThemeName, UtcClock, Viewport, Workspace,
    reduce, render_plain, render_with_theme, resolve as resolve_theme,
};

mod common;
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

/// The plan's acceptance sizes.
const SIZES: [(u16, u16); 3] = [(80, 24), (120, 36), (160, 48)];

/// Friday 2026-01-02 14:32:07 UTC: 09:32 in New York, regular session.
fn frozen_instant() -> Timestamp {
    "2026-01-02T14:32:07Z".parse().expect("valid instant")
}

fn price(value: f64) -> Price {
    Price::try_from(format!("{value:.2}").as_str()).expect("test price")
}

fn qty(value: f64) -> Qty {
    Qty::try_from(format!("{value:.2}").as_str()).expect("test quantity")
}

/// 48 hourly BTC/USD bars ending 2026-01-02 23:00 UTC.
fn candles() -> CandlesResponse {
    let start = Timestamp::from_second(1_767_225_600).expect("epoch");
    let mut last_close = 100.0;
    let candles = (0..48_u32)
        .map(|step| {
            let swing = f64::from(step % 11) - 5.0;
            let close = 100.0 + f64::from(step) * 0.35 + swing * 0.6;
            let open = last_close;
            last_close = close;
            Candle {
                time: start
                    .checked_add(jiff::SignedDuration::from_hours(i64::from(step)))
                    .expect("in range"),
                open: price(open),
                high: price(close.max(open) + 0.9),
                low: price(close.min(open) - 0.9),
                close: price(close),
                volume: qty(120.0 + f64::from((step * 7) % 40)),
                trades: Some(step + 10),
            }
        })
        .collect();
    CandlesResponse {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        venue: Some(ProviderId::Kraken),
        candles,
    }
}

/// A connected Markets session with candles, the venue clock, and three
/// measured frames plus one measured health round trip.
fn chrome_state() -> AppState {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    state.apply_health(&HealthResponse::ready("algopal", OperationalMode::Paper));
    let _ = reduce(
        &mut state,
        Action::SetClock(UtcClock::new(14, 32, 7).expect("valid clock")),
    );
    let _ = reduce(&mut state, Action::SetMarketClock(frozen_instant()));
    for (provider, health) in [
        (FeedProvider::Hyperliquid, FeedHealth::Live),
        (FeedProvider::Kraken, FeedHealth::Stale),
        (FeedProvider::Oanda, FeedHealth::Down),
        (FeedProvider::Yahoo, FeedHealth::Unknown),
    ] {
        let _ = reduce(&mut state, Action::SetFeedHealth { provider, health });
    }
    common::load_candles(&mut state, candles());
    for micros in [820_u64, 910, 1_240] {
        let _ = reduce(
            &mut state,
            Action::FrameRendered(Duration::from_micros(micros)),
        );
    }
    let _ = reduce(&mut state, Action::ApiLatency(Duration::from_micros(4_200)));
    let _ = reduce(&mut state, Action::Tick);
    state
}

fn theme(no_color: bool) -> ResolvedTheme {
    resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(no_color, ColorCapability::TrueColor),
    )
}

fn draw(state: &AppState, width: u16, height: u16, no_color: bool) -> Terminal<TestBackend> {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let theme = theme(no_color);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| render_with_theme(frame, &state, &theme))
        .expect("frame renders");
    terminal
}

fn rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect()
        })
        .collect()
}

fn snapshot(name: &str, state: &AppState, width: u16, height: u16) {
    let terminal = draw(state, width, height, false);
    insta::with_settings!(
        { snapshot_path => "../snapshots", prepend_module_to_snapshot => false },
        {
            insta::assert_snapshot!(name, terminal.backend());
        }
    );
}

#[test]
fn chrome_renders_at_the_three_acceptance_sizes() {
    for (width, height) in SIZES {
        snapshot(
            &format!("chrome_markets_{width}x{height}"),
            &chrome_state(),
            width,
            height,
        );
    }
}

#[test]
fn the_block_clock_header_renders_at_160x48() {
    let mut state = chrome_state();
    let _ = reduce(&mut state, Action::SetHeaderClock(true));
    snapshot("chrome_header_clock_160x48", &state, 160, 48);
    // Below 160×44 the header yields its rows back to the body.
    let regions = {
        let mut small = state.clone();
        small.set_viewport(Viewport::new(150, 48));
        small.frame_regions()
    };
    assert!(regions.header.is_none());
}

#[test]
fn the_strict_ascii_frame_is_seven_bit_everywhere() {
    let mut state = chrome_state();
    let _ = reduce(&mut state, Action::SetAscii(true));
    let _ = reduce(&mut state, Action::SetHeaderClock(true));
    for workspace in Workspace::ALL {
        let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
        for (width, height) in [(80_u16, 24_u16), (120, 36), (160, 48), (200, 60)] {
            for (y, row) in rows(&draw(&state, width, height, false)).iter().enumerate() {
                assert!(
                    row.is_ascii(),
                    "{workspace:?} {width}x{height} row {y} is not 7-bit: {row:?}"
                );
            }
        }
    }
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Markets));
    snapshot("chrome_ascii_120x36", &state, 120, 36);
}

#[test]
fn no_color_leaves_every_cell_on_the_terminal_default() {
    let state = chrome_state();
    for (width, height) in SIZES {
        let terminal = draw(&state, width, height, true);
        for cell in &terminal.backend().buffer().content {
            assert_eq!(cell.fg, Color::Reset);
            assert_eq!(cell.bg, Color::Reset);
        }
        // The session status and the bands are still spelled out.
        let top = rows(&terminal).remove(0);
        assert!(top.contains("[KILL]"), "{top}");
    }
}

#[test]
fn no_size_from_80x24_to_240x70_clips_the_chrome() {
    let state = chrome_state();
    for width in (80_u16..=240).step_by(8) {
        for height in [24_u16, 30, 36, 44, 48, 60, 70] {
            let lines = rows(&draw(&state, width, height, false));
            assert_eq!(lines.len(), usize::from(height));
            let status = &lines[0];
            assert!(status.ends_with("[KILL]"), "{width}x{height}: {status}");
            assert!(status.contains("QUANT//OS"), "{width}x{height}: {status}");
            assert!(status.contains("PAPER"), "{width}x{height}: {status}");
            assert!(
                status.contains("14:32:07 UTC"),
                "{width}x{height}: {status}"
            );
            let footer = &lines[usize::from(height) - 1];
            assert!(footer.contains("quant@os:~$"), "{width}x{height}: {footer}");
            if height >= 30 {
                assert!(
                    lines[1].contains("PULSE BTC/USD"),
                    "{width}x{height}: {}",
                    lines[1]
                );
                assert!(lines[1].contains("FR "), "{width}x{height}: {}", lines[1]);
            }
            // The venue clock keeps its time from 112 columns; narrower bars
            // compact it to the session tag before feeds lose their tags.
            if width >= 112 {
                assert!(
                    status.contains("NY 09:32 ● OPEN"),
                    "{width}x{height}: {status}"
                );
            }
        }
    }
}

#[test]
fn the_venue_clock_follows_the_exchange_calendar() {
    let state = chrome_state();
    let reading = state.chrome().clock.clone().expect("evaluated");
    assert_eq!(reading.local.hhmm(), "09:32");
    assert_eq!(reading.session.detail, "Closes in 6h 28m");
    let line = rows(&draw(&state, 200, 60, false)).remove(0);
    assert!(line.contains("Closes in 6h 28m"), "{line}");
    assert!(line.contains("NY 09:32 ● OPEN"), "{line}");
}

#[test]
fn the_pulse_reports_real_candles_only() {
    let empty = AppState::new();
    assert!(empty.chrome().pulse.is_none(), "no data, no pulse");
    let state = chrome_state();
    let pulse = state.chrome().pulse.clone().expect("pulse from candles");
    assert_eq!(pulse.symbol, "BTC/USD");
    assert_eq!(
        pulse.last.map(|last| last.to_string()),
        Some("115.25".to_owned())
    );
    assert_eq!(pulse.change_window, "24h");
    assert!(pulse.rsi.is_some());
    assert!(pulse.bid_share.is_none(), "no live book, no L2 share");
    let strip = rows(&draw(&state, 200, 60, false)).remove(1);
    assert!(strip.contains("L2 --"), "{strip}");
    assert!(strip.contains("OMS AWAIT"), "{strip}");
    assert!(strip.contains("WS off"), "{strip}");
}

#[test]
fn the_rail_expands_collapses_and_routes_clicks() {
    let mut state = chrome_state();
    state.set_viewport(Viewport::new(160, 48));
    assert!(state.rail_expanded(), "auto-expands at 140+ columns");
    let regions = state.frame_regions();
    assert_eq!(regions.rail.width, 20);
    let text = rows(&draw(&state, 160, 48, false)).join("\n");
    assert!(text.contains("1 Research"), "{text}");
    assert!(text.contains("5 Governance"), "{text}");
    assert!(text.contains("^K Palette"), "{text}");

    // A click on the "3 Execution" row selects the workspace.
    let row = regions.rail.y + 1 + 2;
    assert_eq!(
        state.chrome_hit(regions.rail.x + 4, row),
        Some(ChromeHit::Workspace(Workspace::Execution))
    );
    let _ = reduce(
        &mut state,
        Action::MouseDown {
            column: regions.rail.x + 4,
            row,
        },
    );
    assert_eq!(state.workspace(), Workspace::Execution);

    // `b` collapses it; the body gets the columns back.
    let _ = reduce(&mut state, Action::ToggleRail);
    assert_eq!(state.chrome().rail, RailMode::Collapsed);
    assert_eq!(state.frame_regions().rail.width, 5);
    // Below 120 columns it stays compact even when expanded on request.
    let _ = reduce(&mut state, Action::SetRailMode(RailMode::Expanded));
    state.set_viewport(Viewport::new(110, 36));
    assert_eq!(state.frame_regions().rail.width, 5);
}

#[test]
fn rail_counters_render_only_when_a_daemon_reports_them() {
    let mut state = chrome_state();
    let without = rows(&draw(&state, 160, 48, false)).join("\n");
    assert!(!without.contains("HALT"), "{without}");
    let _ = reduce(
        &mut state,
        Action::SetRailCounts(RailCounts {
            positions: Some(2),
            bots: Some(1),
            alerts: Some(3),
        }),
    );
    let _ = reduce(&mut state, Action::SetKillSwitch(true));
    let with = rows(&draw(&state, 160, 48, false));
    let text = with.join("\n");
    assert!(text.contains("3 Execution"), "{text}");
    assert!(text.contains("2/1"), "{text}");
    assert!(text.contains("HALT"), "{text}");
    assert!(with[0].contains("HALTED"), "{}", with[0]);
}

#[test]
fn the_kill_control_and_the_ai_button_answer_without_faking_a_daemon() {
    let mut state = chrome_state();
    state.set_viewport(Viewport::new(120, 36));
    let status = state.frame_regions().status;
    let _ = reduce(
        &mut state,
        Action::MouseDown {
            column: status.right() - 2,
            row: status.y,
        },
    );
    assert!(!state.chrome().halted, "the TUI never halts by itself");
    let last = state.toasts().visible().last().expect("acknowledged");
    // Somebody who presses this in an emergency has to learn two things at
    // once: nothing stopped, and what does stop it.
    for part in ["STOPPED NOTHING", "algopal kill halt"] {
        assert!(last.message().contains(part), "{}", last.message());
    }

    let _ = reduce(&mut state, Action::AiTerminalRequested);
    let last = state.toasts().visible().last().expect("acknowledged");
    assert!(last.message().contains("Phase 6"), "{}", last.message());
}

#[test]
fn a_screen_that_reads_no_ledger_claims_nothing_about_it() {
    // The daemon on the same machine may hold positions, run bots, enforce
    // other limits and be halted. None of that reaches this screen (AP-012).
    for (workspace, claims) in [
        (
            Workspace::Governance,
            &["$25000", "Max Drawdown", "OFF (HALT_NEW", "DISABLED (allow"][..],
        ),
        (
            Workspace::Execution,
            &["No working paper orders", "No open positions"][..],
        ),
        (Workspace::Intelligence, &["No paper bots running"][..]),
    ] {
        let mut state = chrome_state();
        let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
        let text = rows(&draw(&state, 200, 60, false)).join("\n");
        for claim in claims.iter().chain(&["Phase 5b"]) {
            assert!(
                !text.contains(claim),
                "{workspace:?} says {claim:?}:\n{text}"
            );
        }
        assert!(
            text.contains("Not connected to the daemon"),
            "{workspace:?}:\n{text}"
        );
    }
}

#[test]
fn the_footer_completes_recalls_and_logs_commands() {
    let mut state = chrome_state();
    let _ = reduce(&mut state, Action::OpenCommandLine);
    for character in "tel".chars() {
        let _ = reduce(&mut state, Action::CommandLineInput(character));
    }
    let footer = rows(&draw(&state, 120, 36, false)).remove(35);
    assert!(footer.contains("quant@os:~$ tel█emetry on"), "{footer}");
    let _ = reduce(&mut state, Action::CommandLineComplete);
    let input = state.command_line().input().to_owned();
    let _ = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input,
            now: frozen_instant(),
        },
    );
    assert_eq!(state.chrome().telemetry, TelemetryMode::On);

    let _ = reduce(&mut state, Action::OpenCommandLine);
    let _ = reduce(&mut state, Action::CommandLineHistory(-1));
    assert_eq!(state.command_line().input(), "telemetry on");
    let _ = reduce(&mut state, Action::CloseCommandLine);

    let _ = reduce(&mut state, Action::ToggleExecLog);
    let screen = rows(&draw(&state, 120, 36, false)).join("\n");
    assert!(screen.contains("EXEC LOG"), "{screen}");
    assert!(screen.contains(":telemetry on"), "{screen}");
}

#[test]
fn plain_output_carries_the_clock_and_telemetry_lines() {
    let text = render_plain(&chrome_state());
    assert!(text.contains("QUANT//OS | PAPER | Markets"), "{text}");
    assert!(
        text.contains("Clock: 14:32:07 UTC | NYSE 09:32 OPEN | Closes in 6h 28m"),
        "{text}"
    );
    assert!(text.contains("Telemetry: pulse BTC/USD 115.25"), "{text}");
    assert!(text.contains("oms AWAITING DAEMON"), "{text}");
    assert!(
        text.lines()
            .all(|line| !line.chars().any(|c| ('\u{2500}'..='\u{259f}').contains(&c))),
        "{text}"
    );
}
