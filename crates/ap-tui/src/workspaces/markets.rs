//! Markets workspace body: watchlist, chart, order book, news, and calendar.
//!
//! The generic tiling renderer in [`crate::render`] owns pane borders, focus,
//! zoom, and mouse geometry. This module only fills the pane body through
//! [`render_pane_content`].
//!
//! Every value is read from [`AppState`]. Nothing here reads a clock, opens a
//! socket, or invents a quote: without a loaded feed the watchlist shows
//! neutral `=` markers and `--` values, the order book draws a labelled
//! schematic ladder, and the news and calendar panes keep their empty states.
//! When a closed candle window is present, the watchlist derives its last
//! price, change, and sparkline from it, and the chart uses the `P4-T05` ASCII
//! chart primitive. A pane too short for that primitive's minimum geometry
//! falls back to a compact sparkline built from the same candles.

use std::fmt::{self, Write as _};

use ap_api::{CandlesQuery, CandlesResponse};
use ap_core::enums::{ProviderId, Timeframe};
use jiff::{SignedDuration, Timestamp};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{AppState, PaneState};
use crate::theme::{ColorRole, Movement, ResolvedTheme};
use crate::widgets::chart::{
    Cell, ChartCandle, ChartIndicators, ChartMode, ChartOverlays, MarketChartParams, Tone,
    render_market_chart,
};
use crate::widgets::gauge::render_density_gauge;
use crate::widgets::price::format_terminal_price;
use crate::widgets::spark::render_sparkline;
use crate::widgets::{elide, text_width};

/// Symbols the Phase 4 watchlist tracks, in display order.
const WATCHLIST_SYMBOLS: [&str; 5] = ["BTC/USD", "ETH/USD", "SOL/USD", "XAU/USD", "PAXG/USD"];

/// Bars loaded when a watchlist row is opened; the default `--limit` of
/// `algopal candles` and of `:candles`.
pub const DEFAULT_CANDLE_LIMIT: u32 = 500;

/// Timeframe loaded when a watchlist row is opened; the default `--tf` of
/// `algopal candles` and of `:candles`.
pub const DEFAULT_CANDLE_TIMEFRAME: Timeframe = Timeframe::H1;

/// The watchlist symbol shown at `row`, or `None` past the last row.
#[must_use]
pub fn watchlist_symbol(row: usize) -> Option<&'static str> {
    WATCHLIST_SYMBOLS.get(row).copied()
}

/// The closed-candle query for the latest `limit` bars of `symbol` up to
/// `now`: the half-open window `[now - limit × timeframe, now)`.
///
/// `venue` restricts the read to one provider. Without it the client keeps a
/// single venue by the same rule as `algopal backtest`, so bars from two
/// venues are never interleaved. `now` comes from the shell; this function
/// never reads a clock.
///
/// # Errors
///
/// Returns a readable reason when the symbol is blank, `limit` is zero, or
/// the window does not fit the timestamp range.
pub fn latest_candles_query(
    symbol: &str,
    timeframe: Timeframe,
    limit: u32,
    venue: Option<ProviderId>,
    now: Timestamp,
) -> Result<CandlesQuery, String> {
    let symbol = symbol.trim();
    if symbol.is_empty() {
        return Err("candles needs a symbol, for example BTC/USD".to_owned());
    }
    if limit == 0 {
        return Err("candles --limit must be at least 1".to_owned());
    }
    let span = ap_data::timeframe_millis(timeframe)
        .checked_mul(i64::from(limit))
        .ok_or_else(|| "candles window is too large".to_owned())?;
    let start = now
        .checked_sub(SignedDuration::from_millis(span))
        .map_err(|error| format!("candles window is out of range: {error}"))?;
    let query = CandlesQuery::new(symbol, timeframe, start, now);
    Ok(match venue {
        Some(venue) => query.with_venue(venue),
        None => query,
    })
}

/// Most ladder levels drawn on each side of the order-book placeholder.
const MAX_BOOK_LEVELS: usize = 8;

/// Fills one Markets pane body.
///
/// `area` is the pane's content rectangle: the generic tiling renderer has
/// already drawn the border, so this function never draws one. The body is
/// selected by [`PaneState::title`], which is how the workspace model names
/// `Watchlist`, `Chart`, `Order Book`, `News`, and `Calendar` panes.
///
/// The output is pure: the same `(area, pane, state, theme)` always produces
/// the same cells, and no live quote or order is fabricated when a feed is
/// absent.
pub fn render_pane_content(
    frame: &mut Frame<'_>,
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let lines = match pane.title {
        "Watchlist" => watchlist_lines(area, pane, state, theme),
        "Chart" => chart_lines(area, pane, state, theme),
        "Order Book" => order_book_lines(area, pane, state, theme),
        "News" => news_lines(area, pane, state, theme),
        "Calendar" => calendar_lines(area, pane, state, theme),
        _ => fallback_lines(area, pane, theme),
    };

    let lines: Vec<Line<'static>> = lines.into_iter().take(usize::from(area.height)).collect();
    frame.render_widget(Paragraph::new(lines), area);
}

/// Whether `pane` is the focused pane of the active tab.
fn is_focused(pane: &PaneState, state: &AppState) -> bool {
    state.focus() == pane.id
}

/// A bold pane heading, elided to the available width.
fn header_line(text: &str, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(Span::styled(
        elide(text, width),
        theme.style(ColorRole::Fg).add_modifier(Modifier::BOLD),
    ))
}

/// A muted single-line note, elided to the available width.
fn muted_line(text: &str, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(Span::styled(
        elide(text, width),
        theme.style(ColorRole::Muted),
    ))
}

/// Appends one muted hint line.
fn push_footer(lines: &mut Vec<Line<'static>>, text: &str, width: usize, theme: &ResolvedTheme) {
    lines.push(muted_line(text, width, theme));
}

/// Selected-row styling; reverse video keeps the row visible without colour.
fn selection_style(theme: &ResolvedTheme) -> Style {
    if theme.colors_enabled() {
        theme.selection_style()
    } else {
        Style::default().add_modifier(Modifier::REVERSED)
    }
}

// ---------------------------------------------------------------------------
// Watchlist
// ---------------------------------------------------------------------------

/// One watchlist row, derived only from state the app already holds.
#[derive(Debug)]
struct WatchRow {
    symbol: &'static str,
    /// Last close of the matching candle window.
    last: Option<f64>,
    /// Change from the previous closed bar to the last close.
    change_pct: Option<f64>,
    movement: Movement,
    sparkline: Option<String>,
}

/// Builds the five fixed watchlist rows.
///
/// Only a loaded [`CandlesResponse`] whose symbol matches a row supplies a
/// price. Every other row stays explicitly empty rather than showing a
/// made-up quote.
fn watchlist_rows(state: &AppState) -> Vec<WatchRow> {
    WATCHLIST_SYMBOLS
        .iter()
        .copied()
        .map(|symbol| {
            let window = state
                .data()
                .candles
                .as_ref()
                .filter(|response| response.symbol.eq_ignore_ascii_case(symbol));

            let Some(window) = window else {
                return WatchRow {
                    symbol,
                    last: None,
                    change_pct: None,
                    movement: Movement::Flat,
                    sparkline: None,
                };
            };

            let closes: Vec<f64> = window
                .candles
                .iter()
                .map(|candle| decimal_as_f64(&candle.close.amount()))
                .collect();
            let Some(last) = closes.last().copied() else {
                return WatchRow {
                    symbol,
                    last: None,
                    change_pct: None,
                    movement: Movement::Flat,
                    sparkline: None,
                };
            };

            let change_pct = if closes.len() >= 2 {
                let previous = closes[closes.len() - 2];
                if previous.abs() > 0.0 {
                    Some((last - previous) / previous * 100.0)
                } else {
                    None
                }
            } else {
                None
            };
            let movement = movement_of(change_pct);
            let spark_start = closes.len().saturating_sub(24);
            let sparkline = Some(render_sparkline(&closes[spark_start..], false));

            WatchRow {
                symbol,
                last: Some(last),
                change_pct,
                movement,
                sparkline,
            }
        })
        .collect()
}

/// The movement legend on one line.
const WATCH_LEGEND: &str = "▲ up · ▼ down · = flat · · no feed";

/// The movement legend over two lines, so both direction signs and their
/// words stay readable in a narrow pane (80×24 gives the watchlist 20 cells).
const WATCH_LEGEND_NARROW: [&str; 2] = ["▲ up · ▼ down", "= flat · · no feed"];

/// The focused key hint, and the short form for narrow panes.
const WATCH_HINT: &str = "focused · ↑/↓ row · Enter chart · PgUp/PgDn · z zoom";
const WATCH_HINT_NARROW: &str = "focused · ↑/↓ rows";

/// Narrowest body that still shows the change column (`SYMBOL` + `CHG`).
const WATCH_CHANGE_WIDTH: usize = 19;

/// Renders the watchlist body.
fn watchlist_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);
    let rows = watchlist_rows(state);
    let scroll = usize::from(pane.scroll).min(rows.len().saturating_sub(1));
    let loaded = rows.iter().filter(|row| row.last.is_some()).count();

    let heading = watchlist_heading(rows.len(), scroll, width);
    let mut lines = vec![header_line(&heading, width, theme)];
    if loaded == 0 {
        lines.push(muted_line("no quote feed", width, theme));
    } else {
        lines.push(muted_line(&format!("{loaded} with candles"), width, theme));
    }
    if height >= 3 {
        let table = if width >= 40 {
            format!("   {:<8}{:>12}{:>8}  SPARK", "SYMBOL", "LAST", "CHG")
        } else if width >= 29 {
            format!("   {:<8}{:>10}{:>8}", "SYMBOL", "LAST", "CHG")
        } else if width >= WATCH_CHANGE_WIDTH {
            format!("   {:<8}{:>8}", "SYMBOL", "CHG")
        } else {
            "   SYMBOL".to_owned()
        };
        lines.push(muted_line(&table, width, theme));
    }

    // The legend, plus one key-hint row while focused, stay pinned to the
    // bottom so scrolling never hides the meaning of the glyphs.
    let legend: &[&str] = if text_width(WATCH_LEGEND) <= width {
        &[WATCH_LEGEND]
    } else {
        &WATCH_LEGEND_NARROW
    };
    let footer_rows = legend.len() + usize::from(focused);
    for (index, row) in rows.iter().enumerate().skip(scroll) {
        if lines.len() >= height.saturating_sub(footer_rows) {
            break;
        }
        lines.push(watch_row_line(row, index, pane, width, theme));
    }

    for text in legend {
        if height > lines.len() {
            push_footer(&mut lines, text, width, theme);
        }
    }
    if focused && height > lines.len() {
        let hint = if text_width(WATCH_HINT) <= width {
            WATCH_HINT
        } else {
            WATCH_HINT_NARROW
        };
        push_footer(&mut lines, hint, width, theme);
    }

    lines
}

/// The widest watchlist heading that fits: count first, then the scroll offset.
fn watchlist_heading(symbols: usize, scroll: usize, width: usize) -> String {
    let scrolled = if scroll > 0 {
        format!(" · scroll {scroll}")
    } else {
        String::new()
    };
    [
        format!("WATCHLIST · {symbols} symbols{scrolled}"),
        format!("WATCHLIST · {symbols}{scrolled}"),
        format!("WATCHLIST{scrolled}"),
    ]
    .into_iter()
    .find(|candidate| text_width(candidate) <= width)
    .unwrap_or_else(|| "WATCHLIST".to_owned())
}

/// Renders one watchlist row at the widest tier that fits.
fn watch_row_line(
    row: &WatchRow,
    index: usize,
    pane: &PaneState,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let selected = pane.selected_row == u16::try_from(index).ok();
    let base = if selected {
        selection_style(theme)
    } else {
        theme.style(ColorRole::Fg)
    };
    let movement_style = if selected {
        selection_style(theme)
    } else if row.last.is_some() {
        theme.movement_style(row.movement)
    } else {
        theme.style(ColorRole::Muted)
    };
    let glyph = if row.last.is_some() {
        row.movement.glyph()
    } else {
        "·"
    };

    let last = row.last.map_or_else(
        || "--".to_owned(),
        |value| format_terminal_price(Some(value)),
    );
    let change = row
        .change_pct
        .map_or_else(|| "--".to_owned(), |value| format!("{value:+.2}%"));

    let body = if width >= 40 {
        let last = elide(&last, 12);
        let change = elide(&change, 8);
        let spark_width = width.saturating_sub(33);
        let spark = row.sparkline.as_deref().map_or_else(
            || " ".repeat(spark_width),
            |text| format!("{:<spark_width$}", elide(text, spark_width)),
        );
        format!(" {:<8}{last:>12}{change:>8}  {spark}", row.symbol)
    } else if width >= 29 {
        let last = elide(&last, 10);
        let change = elide(&change, 8);
        format!(" {:<8}{last:>10}{change:>8}", row.symbol)
    } else if width >= WATCH_CHANGE_WIDTH {
        let change = elide(&change, 8);
        format!(" {:<8}{change:>8}", row.symbol)
    } else {
        format!(" {:<8}", row.symbol)
    };

    let marker = if selected { "▸" } else { " " };
    Line::from(vec![
        Span::styled(marker.to_owned(), base),
        Span::styled(glyph.to_owned(), movement_style),
        Span::styled(body, base),
    ])
}

// ---------------------------------------------------------------------------
// Chart
// ---------------------------------------------------------------------------

/// Renders the chart body, choosing the full primitive or a compact fallback.
fn chart_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let Some(response) = state.data().candles.as_ref() else {
        return chart_placeholder_lines(area, pane, state, theme, "No closed candles loaded.");
    };
    let candles = chart_candles(response);
    if candles.is_empty() {
        return chart_placeholder_lines(area, pane, state, theme, "No closed candles loaded.");
    }

    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let footer_rows = usize::from(is_focused(pane, state));
    let chart_height = height.saturating_sub(3 + footer_rows);
    if width >= 30 && chart_height >= 10 {
        full_chart_lines(area, pane, state, theme, response, &candles)
    } else {
        compact_chart_lines(area, pane, state, theme, response, &candles)
    }
}

/// Renders the `P4-T05` candle chart with its volume strip and time axis.
#[allow(clippy::too_many_lines)] // header, rows, volume, axis, summary, footer
fn full_chart_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
    response: &CandlesResponse,
    candles: &[ChartCandle],
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);
    let footer_rows = usize::from(focused);

    let heading = chart_header_text(response, candles, pane.scroll);
    let mut lines = vec![header_line(&heading, width, theme)];

    let chart_height = height.saturating_sub(3 + footer_rows).clamp(10, 26);
    let width_cols = width.saturating_sub(11).clamp(20, 110);
    let indicators = ChartIndicators::default();
    let rendered = render_market_chart(&MarketChartParams {
        candles,
        indicators: &indicators,
        mode: ChartMode::Candle,
        overlays: ChartOverlays::default(),
        strict_ascii: false,
        width_cols,
        height_rows: chart_height,
        pan_offset: usize::from(pane.scroll),
        precision: 2,
        cursor_col: None,
        entry_price: None,
    });
    if rendered.rows.is_empty() {
        return chart_placeholder_lines(
            area,
            pane,
            state,
            theme,
            "No bars in the selected window.",
        );
    }

    let label_width = rendered
        .rows
        .iter()
        .map(|row| row.price_label.chars().count())
        .max()
        .unwrap_or(1)
        .max(1);

    for row in &rendered.rows {
        if lines.len() + 2 + footer_rows > height {
            break;
        }
        let label = format!("{:>label_width$} ", row.price_label);
        let mut spans = vec![Span::styled(label, theme.style(ColorRole::Muted))];
        spans.extend(chart_cell_spans(&row.cells, theme));
        lines.push(Line::from(spans));
    }

    if lines.len() + footer_rows < height {
        let label = format!("{:>label_width$} ", "VOL");
        let mut spans = vec![Span::styled(label, theme.style(ColorRole::Muted))];
        spans.extend(chart_cell_spans(&rendered.volume_row, theme));
        lines.push(Line::from(spans));
    }
    if lines.len() + footer_rows < height {
        let axis = format!("{:>label_width$} {}", "", rendered.time_axis);
        lines.push(muted_line(&axis, width, theme));
    }
    if lines.len() + footer_rows < height {
        lines.push(muted_line(&range_text(candles), width, theme));
    }
    if focused && lines.len() < height {
        push_footer(&mut lines, "focused · PgUp/PgDn pan · z zoom", width, theme);
    }

    lines
}

/// Renders a compact sparkline when the pane is too short for the full chart.
fn compact_chart_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
    response: &CandlesResponse,
    candles: &[ChartCandle],
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);

    let heading = chart_header_text(response, candles, pane.scroll);
    let mut lines = vec![header_line(&heading, width, theme)];

    if height > lines.len() {
        lines.push(last_price_line(candles, width, theme));
    }
    if height > lines.len() {
        lines.push(muted_line(&range_text(candles), width, theme));
    }
    if height > lines.len() {
        let closes: Vec<f64> = candles.iter().map(|candle| candle.close).collect();
        let spark_width = width.saturating_sub(1).max(4);
        let start = closes.len().saturating_sub(spark_width);
        lines.push(Line::from(Span::styled(
            render_sparkline(&closes[start..], false),
            theme.style(ColorRole::Fg),
        )));
    }
    if focused && height > lines.len() {
        push_footer(&mut lines, "focused · PgUp/PgDn pan · z zoom", width, theme);
    }

    lines
}

/// Renders the deterministic empty-chart state.
fn chart_placeholder_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
    message: &str,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);

    let mut lines = vec![header_line("CHART · no data", width, theme)];
    if height > lines.len() {
        lines.push(muted_line(message, width, theme));
    }
    if height > lines.len() {
        lines.push(muted_line(
            "Enter on a watchlist row, or :candles <symbol>",
            width,
            theme,
        ));
    }
    if height > lines.len() {
        lines.push(muted_line(
            &format!("Feed: {}", state.status().connection.label()),
            width,
            theme,
        ));
    }
    if focused && height > lines.len() {
        push_footer(&mut lines, "focused · waiting for candles", width, theme);
    }

    lines
}

/// Builds the chart heading: symbol, timeframe, bar count, and pan offset.
fn chart_header_text(response: &CandlesResponse, candles: &[ChartCandle], scroll: u16) -> String {
    let mut heading = format!(
        "CHART · {} · {} · {} bars",
        response.symbol,
        timeframe_label(response.timeframe),
        candles.len()
    );
    if let Some(change) = window_change(candles) {
        let _ = write!(
            heading,
            " · {} {change:+.2}%",
            movement_of(Some(change)).glyph()
        );
    }
    if scroll > 0 {
        let _ = write!(heading, " · pan {scroll}");
    }
    heading
}

/// Renders the last close and its signed change.
fn last_price_line(candles: &[ChartCandle], width: usize, theme: &ResolvedTheme) -> Line<'static> {
    let last = candles.last().map_or_else(
        || "--".to_owned(),
        |candle| format_terminal_price(Some(candle.close)),
    );
    let change = window_change(candles);
    let movement = movement_of(change);
    let percent = change.map_or_else(|| "--".to_owned(), |value| format!("{value:+.2}%"));
    let text = format!("last {last} {} {percent}", movement.glyph());
    Line::from(Span::styled(
        elide(&text, width),
        theme.movement_style(movement),
    ))
}

/// Converts the API's exact decimal candles into the chart's display doubles.
///
/// The chart's geometry is IEEE-754 by design (`crate::widgets::chart`); the
/// trading path keeps the exact `Price`/`Qty` values this only reads.
fn chart_candles(response: &CandlesResponse) -> Vec<ChartCandle> {
    response
        .candles
        .iter()
        .map(|candle| ChartCandle {
            time: candle.time.as_millisecond(),
            open: decimal_as_f64(&candle.open.amount()),
            high: decimal_as_f64(&candle.high.amount()),
            low: decimal_as_f64(&candle.low.amount()),
            close: decimal_as_f64(&candle.close.amount()),
            volume: decimal_as_f64(&candle.volume.amount()),
        })
        .collect()
}

/// Groups consecutive cells of the same tone into styled spans.
fn chart_cell_spans(cells: &[Cell], theme: &ResolvedTheme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut run = String::new();
    let mut current: Option<Tone> = None;

    for cell in cells {
        if current != Some(cell.tone) {
            if let Some(tone) = current {
                spans.push(Span::styled(
                    std::mem::take(&mut run),
                    tone_style(theme, tone),
                ));
            }
            current = Some(cell.tone);
        }
        run.push(cell.ch);
    }
    if let Some(tone) = current {
        spans.push(Span::styled(run, tone_style(theme, tone)));
    }
    spans
}

/// Maps a chart tone onto a semantic theme role.
fn tone_style(theme: &ResolvedTheme, tone: Tone) -> Style {
    let role = match tone {
        Tone::Up => ColorRole::Up,
        Tone::Down => ColorRole::Down,
        Tone::Ema20 | Tone::Supertrend | Tone::Ichimoku | Tone::Entry => ColorRole::Accent,
        Tone::Ema50 | Tone::Keltner => ColorRole::Warn,
        Tone::Vwap => ColorRole::Fg,
        Tone::Bb | Tone::Neutral => ColorRole::Muted,
        Tone::Axis => ColorRole::Border,
        Tone::Cursor => ColorRole::Focus,
    };
    theme.style(role)
}

// ---------------------------------------------------------------------------
// Order book
// ---------------------------------------------------------------------------

/// Renders the labelled L2 ladder placeholder.
#[allow(clippy::too_many_lines)] // header, columns, two sides, spread, footer
fn order_book_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);
    let symbol = state
        .data()
        .candles
        .as_ref()
        .map_or("--", |response| response.symbol.as_str());

    let mut heading = format!("ORDER BOOK · {symbol} · L2 placeholder");
    if pane.scroll > 0 {
        let _ = write!(heading, " · scroll {}", pane.scroll);
    }
    let mut lines = vec![header_line(&heading, width, theme)];

    let footer_rows = 1;
    let show_columns = height >= 12 && width >= 40;
    if show_columns && height > lines.len() + footer_rows {
        lines.push(muted_line(
            &format!("{:<4}{:>10}{:>9}  DEPTH", "SIDE", "PRICE", "SIZE"),
            width,
            theme,
        ));
    }

    let section_rows = usize::from(height >= 8);
    let remaining = height.saturating_sub(lines.len() + footer_rows + 1 + section_rows);
    let per_side = (remaining / 2).min(MAX_BOOK_LEVELS);
    let offset = usize::from(pane.scroll);

    if per_side > 0 {
        if section_rows > 0 {
            lines.push(side_header("ASKS", ColorRole::Down, width, theme));
        }
        for index in 0..per_side {
            lines.push(book_level_line(
                true,
                per_side - index,
                per_side - index,
                per_side,
                offset,
                width,
                theme,
            ));
        }
        lines.push(muted_line("--- SPREAD --  ·  -- bps ---", width, theme));
        if section_rows > 0 {
            lines.push(side_header("BIDS", ColorRole::Up, width, theme));
        }
        for index in 0..per_side {
            lines.push(book_level_line(
                false,
                index + 1,
                index + 1,
                per_side,
                offset,
                width,
                theme,
            ));
        }
    }

    if height > lines.len() {
        let footer = if focused {
            if pane.scroll > 0 {
                format!("focused · scroll {} · no depth feed", pane.scroll)
            } else {
                "focused · no depth feed · schematic bars".to_owned()
            }
        } else if pane.scroll > 0 {
            format!("scroll {} · no depth feed", pane.scroll)
        } else {
            "no depth feed · schematic bars".to_owned()
        };
        push_footer(&mut lines, &footer, width, theme);
    }

    lines
}

/// One ladder row with a side tag and a graded depth bar.
fn book_level_line(
    ask: bool,
    level: usize,
    value: usize,
    max: usize,
    offset: usize,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let tag = if ask {
        format!("a{}", level + offset)
    } else {
        format!("b{}", level + offset)
    };
    let role = if ask { ColorRole::Down } else { ColorRole::Up };
    let gauge_width = if width >= 40 {
        width.saturating_sub(25).clamp(4, 20)
    } else {
        width.saturating_sub(6).clamp(4, 20)
    };
    let value_f = f64::from(u16::try_from(value).unwrap_or(u16::MAX));
    let max_f = f64::from(u16::try_from(max).unwrap_or(u16::MAX));
    let bar = render_density_gauge(value_f, max_f, gauge_width, false);

    if width >= 40 {
        Line::from(vec![
            Span::styled(format!("{tag:<4}"), theme.style(role)),
            Span::styled(format!("{:>10}", "--"), theme.style(ColorRole::Muted)),
            Span::styled(format!("{:>9}  ", "--"), theme.style(ColorRole::Muted)),
            Span::styled(bar, theme.style(role)),
        ])
    } else {
        Line::from(vec![
            Span::styled(format!("{tag:<4}"), theme.style(role)),
            Span::styled(bar, theme.style(role)),
        ])
    }
}

/// A bold side label such as `ASKS` or `BIDS`.
fn side_header(text: &str, role: ColorRole, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(Span::styled(
        elide(text, width),
        theme.style(role).add_modifier(Modifier::BOLD),
    ))
}

// ---------------------------------------------------------------------------
// News and calendar
// ---------------------------------------------------------------------------

/// Renders the news pane's empty state.
fn news_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    empty_feed_lines(
        area,
        pane,
        state,
        theme,
        "NEWS · MARKET INTELLIGENCE",
        "No verified headlines loaded.",
        "The pane stays empty until a news feed is connected.",
    )
}

/// Renders the calendar pane's empty state.
fn calendar_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    empty_feed_lines(
        area,
        pane,
        state,
        theme,
        "CALENDAR · ECONOMIC EVENTS",
        "No scheduled economic events loaded.",
        "Times are UTC; the pane fills when a calendar feed is connected.",
    )
}

/// Shared empty-state body for feed-backed panes.
fn empty_feed_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
    title: &str,
    message: &str,
    detail: &str,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);

    let mut lines = vec![header_line(title, width, theme)];
    if height > lines.len() {
        lines.push(muted_line(message, width, theme));
    }
    if height > lines.len() {
        lines.push(muted_line(detail, width, theme));
    }
    if height > lines.len() {
        lines.push(muted_line(
            &format!("Feed: {}", state.status().connection.label()),
            width,
            theme,
        ));
    }
    if focused && height > lines.len() {
        push_footer(&mut lines, "focused · waiting for feed", width, theme);
    }

    lines
}

/// A deterministic fallback for a pane title this module does not model.
fn fallback_lines(area: Rect, pane: &PaneState, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);

    let mut lines = vec![header_line(&pane.title.to_ascii_uppercase(), width, theme)];
    if height > lines.len() {
        lines.push(muted_line(
            "No Markets view is implemented for this pane yet.",
            width,
            theme,
        ));
    }
    lines
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Converts an exact decimal to the display double used by the chart math.
fn decimal_as_f64(value: &dyn fmt::Display) -> f64 {
    value.to_string().parse::<f64>().unwrap_or(0.0)
}

/// The stable label of a bar interval.
fn timeframe_label(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "?",
    }
}

/// Classifies a signed percentage change.
fn movement_of(change: Option<f64>) -> Movement {
    match change {
        Some(value) if value > 0.0 => Movement::Up,
        Some(value) if value < 0.0 => Movement::Down,
        _ => Movement::Flat,
    }
}

/// Percent change from the first to the last close of a window.
fn window_change(candles: &[ChartCandle]) -> Option<f64> {
    let first = candles.first()?.close;
    let last = candles.last()?.close;
    if first.abs() > 0.0 {
        Some((last - first) / first * 100.0)
    } else {
        None
    }
}

/// Low-to-high range summary for a candle window.
fn range_text(candles: &[ChartCandle]) -> String {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for candle in candles {
        low = low.min(candle.low);
        high = high.max(candle.high);
    }
    if !low.is_finite() || !high.is_finite() {
        return "range --".to_owned();
    }
    format!(
        "range {} – {}  ·  {} bars",
        format_terminal_price(Some(low)),
        format_terminal_price(Some(high)),
        candles.len()
    )
}
