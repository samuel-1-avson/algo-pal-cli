//! The one-row live telemetry strip below the status bar.
//!
//! Ports the web `AsciiTerminalStrip` + `AsciiTelemetryBar`: market pulse on
//! the left, system health on the right.
//!
//! ```text
//!  PULSE BTC/USD ▂▃▅▆█▇ ▲+0.83% │ RSI ▓▓▓▒░░░░ 61.2 │ L2 ████▓░░░ 62%B      FR 1.20ms │ p99 3.40ms │ NET 12ms │ WS 14/s │ OMS AWAIT │ SYS ● NOMINAL ░▒▒░▒▓▒░
//! ```
//!
//! Every value is real or explicitly absent: `--` before a symbol or sample
//! exists, `WS off` without a live feed, `OMS AWAIT` until a daemon answers and
//! `OMS LOST` when it stops, `SYS ◌ SYNC` before the first measured frame,
//! `SYS ◇ DEBUG` in debug builds where frame draw times are shown but not
//! banded (only the release binary matches the frame budget). Nothing is
//! simulated. The bands (`NOMINAL` / `ELEVATED` / `CRITICAL`) are spelled out,
//! so colour is never the only signal. Fields drop by priority so the row never
//! clips.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::chrome::{FRAME_BUDGET_US, Pulse, TelemetryBand, TelemetrySnapshot};
use crate::daemon::DaemonLink;
use crate::state::AppState;
use crate::theme::{ColorRole, Movement, ResolvedTheme};
use crate::widgets::gauge::render_density_gauge;
use crate::widgets::spark::{render_density_spark_tape, render_sparkline};

/// Cells of the RSI and L2 gauges.
const GAUGE_CELLS: usize = 8;
/// Points of the pulse spark.
const SPARK_POINTS: usize = 12;
/// Cells of the frame-time density tape.
const TAPE_CELLS: usize = 16;
/// Separator between fields.
const SEPARATOR: &str = " │ ";

/// Which side of the strip a field sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zone {
    Market,
    System,
}

/// One field with its drop priority (higher drops first).
struct Field {
    zone: Zone,
    priority: u8,
    spans: Vec<Span<'static>>,
}

impl Field {
    fn width(&self) -> usize {
        self.spans.iter().map(Span::width).sum()
    }
}

/// Draws the strip into `area` (one row).
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(line(state, area.width, theme)).style(theme.surface_style()),
        area,
    );
}

/// Builds the strip at exactly `width` cells. Pure.
#[must_use]
pub fn line(state: &AppState, width: u16, theme: &ResolvedTheme) -> Line<'static> {
    let width = usize::from(width);
    let ascii = state.chrome().ascii;
    let telemetry = state.chrome().samples.snapshot();
    let live = state.data().live.active;
    let mut fields = Vec::with_capacity(10);
    fields.extend(market_fields(state.chrome().pulse.as_ref(), ascii, theme));
    let oms = oms_word(&state.daemon_link());
    fields.extend(system_fields(telemetry, live, oms, ascii, theme));

    let separator = SEPARATOR.chars().count();
    let total = |fields: &[Field]| {
        let zone = |zone: Zone| {
            let mut used = 0_usize;
            let mut count = 0_usize;
            for field in fields.iter().filter(|field| field.zone == zone) {
                used += field.width();
                count += 1;
            }
            (used + separator * count.max(1).saturating_sub(1), count)
        };
        let (market, market_count) = zone(Zone::Market);
        let (system, system_count) = zone(Zone::System);
        let gap = usize::from(market_count > 0 && system_count > 0);
        // One leading space so the strip does not touch the rail border.
        1 + market + gap + system + 1
    };
    while total(&fields) > width {
        let Some(victim) = fields
            .iter()
            .enumerate()
            .max_by_key(|(_, field)| field.priority)
            .map(|(index, _)| index)
        else {
            break;
        };
        fields.remove(victim);
    }

    let border = theme.style(ColorRole::Border);
    let join = |zone: Zone| {
        let mut spans = Vec::new();
        for field in fields.iter().filter(|field| field.zone == zone) {
            if !spans.is_empty() {
                spans.push(Span::styled(SEPARATOR, border));
            }
            spans.extend(field.spans.iter().cloned());
        }
        spans
    };
    let mut spans = vec![Span::raw(" ")];
    spans.extend(join(Zone::Market));
    let system = join(Zone::System);
    let used = text_width_of(&spans) + text_width_of(&system);
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used + 1))));
    spans.extend(system);
    spans.push(Span::raw(" "));
    let strip = Line::from(spans);
    if strip.width() > width {
        // Only reachable below the narrowest single field; drop everything
        // rather than cut a value in half.
        return Line::default();
    }
    strip
}

fn text_width_of(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// `PULSE`, `RSI`, and `L2`.
fn market_fields(pulse: Option<&Pulse>, ascii: bool, theme: &ResolvedTheme) -> Vec<Field> {
    let label = |text: &'static str| Span::styled(text, theme.style(ColorRole::Muted));
    let absent = || Span::styled("--", theme.style(ColorRole::Muted));

    let mut pulse_spans = vec![label("PULSE ")];
    match pulse {
        Some(pulse) => {
            pulse_spans.push(Span::styled(pulse.symbol.clone(), theme.bright_style()));
            if pulse.spark.len() >= 2 {
                let start = pulse.spark.len().saturating_sub(SPARK_POINTS);
                pulse_spans.push(Span::styled(
                    format!(" {}", render_sparkline(&pulse.spark[start..], ascii)),
                    theme.info_style(),
                ));
            }
            if let Some(change) = pulse.change_pct {
                let movement = movement_of(change);
                pulse_spans.push(Span::styled(
                    format!(" {}{change:+.2}%", movement.glyph()),
                    theme.style(movement.role()),
                ));
            }
        }
        None => pulse_spans.push(absent()),
    }

    let mut rsi_spans = vec![label("RSI ")];
    match pulse.and_then(|pulse| pulse.rsi) {
        Some(rsi) => {
            let role = if rsi >= 70.0 {
                ColorRole::Warn
            } else if rsi <= 30.0 {
                ColorRole::Accent
            } else {
                ColorRole::Fg
            };
            rsi_spans.push(Span::styled(
                render_density_gauge(rsi, 100.0, GAUGE_CELLS, ascii),
                theme.style(role),
            ));
            rsi_spans.push(Span::styled(format!(" {rsi:.1}"), theme.bright_style()));
        }
        None => rsi_spans.push(absent()),
    }

    let mut l2_spans = vec![label("L2 ")];
    match pulse.and_then(|pulse| pulse.bid_share) {
        Some(share) => {
            let role = if share >= 0.5 {
                ColorRole::Up
            } else {
                ColorRole::Down
            };
            l2_spans.push(Span::styled(
                render_density_gauge(share, 1.0, GAUGE_CELLS, ascii),
                theme.style(role),
            ));
            l2_spans.push(Span::styled(
                format!(" {:.0}%B", share * 100.0),
                theme.bright_style(),
            ));
        }
        None => l2_spans.push(absent()),
    }

    vec![
        Field {
            zone: Zone::Market,
            priority: 30,
            spans: pulse_spans,
        },
        Field {
            zone: Zone::Market,
            priority: 45,
            spans: rsi_spans,
        },
        Field {
            zone: Zone::Market,
            priority: 55,
            spans: l2_spans,
        },
    ]
}

/// `FR`, `p99`, `NET`, `WS`, `OMS`, `SYS`, and the load tape.
fn system_fields(
    telemetry: &TelemetrySnapshot,
    live: bool,
    (oms, oms_role): (&'static str, ColorRole),
    ascii: bool,
    theme: &ResolvedTheme,
) -> Vec<Field> {
    let label = |text: &'static str| Span::styled(text, theme.style(ColorRole::Muted));
    let value = |text: String, band: Option<TelemetryBand>| {
        Span::styled(
            text,
            band.map_or_else(|| theme.bright_style(), |band| band_style(band, theme)),
        )
    };
    let absent = || Span::styled("--", theme.style(ColorRole::Muted));

    let frame_band = telemetry.frame_band();
    let mut fields = vec![Field {
        zone: Zone::System,
        priority: 10,
        spans: vec![
            label("FR "),
            telemetry
                .frame_last_us
                .map_or_else(absent, |us| value(millis(us), frame_band)),
        ],
    }];
    if let Some(p99) = telemetry.frame_p99_us {
        fields.push(Field {
            zone: Zone::System,
            priority: 65,
            spans: vec![label("p99 "), value(millis(p99), frame_band)],
        });
    }
    fields.push(Field {
        zone: Zone::System,
        priority: 20,
        spans: vec![
            label("NET "),
            telemetry
                .net_rtt_us
                .map_or_else(absent, |us| value(millis(us), telemetry.net_band())),
        ],
    });
    fields.push(Field {
        zone: Zone::System,
        priority: 50,
        spans: vec![
            label("WS "),
            match (live, telemetry.ws_rate) {
                (true, Some(rate)) => value(format!("{rate}/s"), None),
                (true, None) => Span::styled("SYNC", theme.style(ColorRole::Muted)),
                (false, _) => Span::styled("off", theme.style(ColorRole::Muted)),
            },
        ],
    });
    fields.push(Field {
        zone: Zone::System,
        priority: 60,
        spans: vec![label("OMS "), Span::styled(oms, theme.style(oms_role))],
    });
    let system = telemetry.system_band();
    let system_span = if let Some(band) = system {
        Span::styled(
            format!("{} {}", band_glyph(band), band.label()),
            band_style(band, theme).add_modifier(Modifier::BOLD),
        )
    } else if telemetry.frame_timing_unbanded() {
        // Debug builds draw slower than the release budget describes; show a
        // neutral state instead of a severity word. A real network band is
        // still reported above.
        Span::styled("◇ DEBUG", theme.style(ColorRole::Muted))
    } else {
        Span::styled("◌ SYNC", theme.style(ColorRole::Muted))
    };
    fields.push(Field {
        zone: Zone::System,
        priority: 15,
        spans: vec![label("SYS "), system_span],
    });
    if !telemetry.frame_tape.is_empty() {
        fields.push(Field {
            zone: Zone::System,
            priority: 80,
            spans: vec![Span::styled(
                render_density_spark_tape(
                    &telemetry.frame_tape,
                    f64::from(FRAME_BUDGET_US),
                    TAPE_CELLS,
                    ascii,
                ),
                frame_band.map_or_else(|| theme.info_style(), |band| band_style(band, theme)),
            )],
        });
    }
    fields
}

/// The daemon in one word.
const fn oms_word(link: &DaemonLink<'_>) -> (&'static str, ColorRole) {
    match link {
        DaemonLink::Absent => ("AWAIT", ColorRole::Muted),
        DaemonLink::Lost { .. } => ("LOST", ColorRole::Danger),
        DaemonLink::Live(daemon) if daemon.health.pump_failing => ("FAILING", ColorRole::Danger),
        DaemonLink::Live(_) => ("OK", ColorRole::Up),
    }
}

/// `1.20ms`, `12.4ms`, `250ms`.
fn millis(micros: u32) -> String {
    let ms = f64::from(micros) / 1_000.0;
    if ms < 10.0 {
        format!("{ms:.2}ms")
    } else if ms < 100.0 {
        format!("{ms:.1}ms")
    } else {
        format!("{ms:.0}ms")
    }
}

/// The band's glyph: distinct per band, so the word is not the only cue.
const fn band_glyph(band: TelemetryBand) -> &'static str {
    match band {
        TelemetryBand::Nominal => "●",
        TelemetryBand::Elevated => "◐",
        TelemetryBand::Critical => "▲",
    }
}

/// The band's semantic colour.
fn band_style(band: TelemetryBand, theme: &ResolvedTheme) -> Style {
    theme.style(match band {
        TelemetryBand::Nominal => ColorRole::Up,
        TelemetryBand::Elevated => ColorRole::Warn,
        TelemetryBand::Critical => ColorRole::Danger,
    })
}

/// The direction of a percent change; anything that rounds to `0.00` is flat.
fn movement_of(change: f64) -> Movement {
    if change >= 0.005 {
        Movement::Up
    } else if change <= -0.005 {
        Movement::Down
    } else {
        Movement::Flat
    }
}

/// Visible width of a rendered strip, for tests.
#[cfg(test)]
fn visible(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::time::Duration;

    use super::{line, millis, visible};
    use crate::state::AppState;
    use crate::theme::{ColorCapability, ResolveOptions, Theme, ThemeName, resolve};

    fn theme() -> crate::theme::ResolvedTheme {
        resolve(
            Theme::builtin(ThemeName::Obsidian),
            ResolveOptions::new(false, ColorCapability::TrueColor),
        )
    }

    #[test]
    fn an_empty_session_shows_honest_placeholders() {
        let state = AppState::new();
        let text = visible(&line(&state, 200, &theme()));
        for needle in [
            "PULSE --",
            "RSI --",
            "L2 --",
            "FR --",
            "NET --",
            "WS off",
            "OMS AWAIT",
            "SYS ◌ SYNC",
        ] {
            assert!(text.contains(needle), "{needle} missing: {text:?}");
        }
        assert_eq!(crate::widgets::text_width(&text), 200);
    }

    #[test]
    fn measured_frames_show_values_and_a_band_word() {
        let mut state = AppState::new();
        for micros in [900_u64, 1_100, 1_300] {
            state.record_frame_time(Duration::from_micros(micros));
        }
        state.record_api_latency(Duration::from_millis(12));
        state.publish_telemetry();
        let text = visible(&line(&state, 200, &theme()));
        assert!(text.contains("FR 1.30ms"), "{text}");
        assert!(text.contains("p99 1.30ms"), "{text}");
        assert!(text.contains("NET 12.0ms"), "{text}");
        assert!(text.contains("SYS ● NOMINAL"), "{text}");
    }

    #[test]
    fn every_width_fits_exactly_or_drops_fields() {
        let state = AppState::new();
        for width in [0_u16, 1, 8, 20, 40, 80, 120, 160, 240] {
            let rendered = line(&state, width, &theme());
            assert!(rendered.width() <= usize::from(width), "width {width}");
        }
        let narrow = visible(&line(&state, 40, &theme()));
        assert!(
            narrow.contains("FR"),
            "the frame time is the last to go: {narrow}"
        );
    }

    #[test]
    fn millis_keeps_three_significant_digits() {
        assert_eq!(millis(1_234), "1.23ms");
        assert_eq!(millis(12_345), "12.3ms");
        assert_eq!(millis(250_000), "250ms");
    }
}
