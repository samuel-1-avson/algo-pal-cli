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

use crate::state::{AppState, ChartStyle, OverlayPreset, PaneState, WatchFilter};
use crate::theme::{ColorRole, Movement, ResolvedTheme};
use crate::widgets::chart::{
    Cell, ChartCandle, ChartIndicators, ChartMode, ChartOverlays, ChartScale, MarketChartParams,
    Tone, aggregate_columns, render_market_chart,
};
use crate::widgets::gauge::render_density_gauge;
use crate::widgets::hd_chart::{AXIS_WIDTH, HdChartParams, candle_at_time, render_hd_market_chart};
use crate::widgets::orderbook::{DepthLevel, build_depth_model, cumulative_bar, summary_text};
use crate::widgets::price::format_terminal_price;
use crate::widgets::price_matrix::{
    MatrixMode, MatrixRender, build_price_matrix_model, render_price_matrix,
};
use crate::widgets::spark::render_sparkline;
use crate::widgets::{elide, text_width, truncate_to_width};

/// Bars loaded when a watchlist row is opened; the default `--limit` of
/// `algopal candles` and of `:candles`.
pub const DEFAULT_CANDLE_LIMIT: u32 = 500;

/// Timeframe loaded when a watchlist row is opened; the default `--tf` of
/// `algopal candles` and of `:candles`.
pub const DEFAULT_CANDLE_TIMEFRAME: Timeframe = Timeframe::H1;

/// The watchlist symbols the pane draws, after the active class filter and the
/// starred-only toggle, in display order.
///
/// The pane's selected row indexes this list, so Enter resolves the row through
/// the same call the renderer uses.
#[must_use]
pub fn watchlist_view(state: &AppState) -> Vec<&'static str> {
    state.visible_watchlist()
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

/// Bars behind a chart load at `timeframe`: about a screenful of that interval,
/// wide enough that the newest stored bar is usually inside the window.
#[must_use]
pub fn timeframe_bars(timeframe: Timeframe) -> u32 {
    match timeframe {
        Timeframe::M1 | Timeframe::M5 => 1_440,
        Timeframe::M15 => 960,
        Timeframe::D1 => 365,
        _ => DEFAULT_CANDLE_LIMIT,
    }
}

/// The candle interval an automatic chart load should use: while a live feed
/// runs, the interval that feed streams (its closed bars can only land in a
/// series at the same interval); otherwise the default view. A key that asks
/// for another interval explicitly still loads that interval.
#[must_use]
pub fn chart_timeframe(state: &AppState) -> Timeframe {
    if state.data().live.active {
        crate::live::DEFAULT_LIVE_CANDLE_TIMEFRAME
    } else {
        DEFAULT_CANDLE_TIMEFRAME
    }
}

/// The venue a chart read should use: the streaming venue while a live feed is
/// enabled, otherwise `None` (the client picks one venue for the symbol).
///
/// A live feed only appends bars from its own venue, so chart loads follow the
/// stream while it is on: history and the live tape stay one venue instead of
/// splicing Coinbase history onto a Hyperliquid stream.
#[must_use]
pub fn chart_venue_for(state: &AppState, symbol: &str) -> Option<ProviderId> {
    // The tape routes each symbol to exactly one venue and folds that venue's
    // quotes into its bars, so the chart reads the same venue the bars come
    // from: history and the live tape can never splice two venues.
    if state.data().live.tape {
        return ap_data::tape::venue_for(symbol);
    }
    state.data().live.venue.filter(|_| state.data().live.active)
}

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
    frame.render_widget(Paragraph::new(lines).style(theme.surface_style()), area);
}

/// Whether `pane` is the focused pane of the active tab.
fn is_focused(pane: &PaneState, state: &AppState) -> bool {
    state.focus() == pane.id
}

/// A bold pane heading, elided to the available width.
fn header_line(text: &str, width: usize, theme: &ResolvedTheme) -> Line<'static> {
    Line::from(Span::styled(elide(text, width), theme.bright_style()))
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

/// Builds one row per visible watchlist symbol.
///
/// Only a loaded [`CandlesResponse`] whose symbol matches a row supplies a
/// price. Every other row stays explicitly empty rather than showing a
/// made-up quote.
fn watch_row(state: &AppState, symbol: &'static str) -> WatchRow {
    let live_quote = state.data().live.quote_for(symbol);
    let window = state
        .data()
        .candles
        .as_ref()
        .filter(|response| response.symbol.eq_ignore_ascii_case(symbol));

    if let Some(quote) = live_quote {
        let last_f = quote.last.amount().to_string().parse::<f64>().ok();
        // A venue-reported 24h open beats the previous distinct price:
        // it is the change a trader reads, not the change since the
        // feed connected.
        let prev_f = quote
            .open_24h
            .or(quote.prev)
            .and_then(|p| p.amount().to_string().parse::<f64>().ok());
        let change_pct = match (last_f, prev_f) {
            (Some(last), Some(prev)) if prev.abs() > 0.0 => Some((last - prev) / prev * 100.0),
            _ => None,
        };
        let movement = movement_of(change_pct);
        let sparkline = if quote.history.len() >= 2 {
            let start = quote.history.len().saturating_sub(24);
            Some(render_sparkline(&quote.history[start..], false))
        } else {
            window.and_then(|w| {
                let closes: Vec<f64> = w
                    .candles
                    .iter()
                    .map(|candle| decimal_as_f64(&candle.close.amount()))
                    .collect();
                (!closes.is_empty()).then(|| {
                    let start = closes.len().saturating_sub(24);
                    render_sparkline(&closes[start..], false)
                })
            })
        };
        return WatchRow {
            symbol,
            last: last_f,
            change_pct,
            movement,
            sparkline,
        };
    }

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
}

/// How many watchlist rows have a quote or a loaded candle window.
///
/// Counted without building rows: the header needs the number on every frame,
/// and building a sparkline per symbol just to count it is what made the tape
/// miss the frame budget.
fn watchlist_loaded(state: &AppState) -> usize {
    let candle_symbol = state
        .data()
        .candles
        .as_ref()
        .filter(|window| !window.candles.is_empty())
        .map(|window| window.symbol.as_str());
    watchlist_view(state)
        .iter()
        .filter(|symbol| {
            state.data().live.quote_for(symbol).is_some()
                || candle_symbol.is_some_and(|name| name.eq_ignore_ascii_case(symbol))
        })
        .count()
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

/// Shortest body that still shows the filter pills.
///
/// The pill row takes one line. With it, a body needs 12 rows: heading, status,
/// pills, table header, body rows, two legend lines, and the focus hint. Below
/// 12 rows the pills are hidden so more symbols stay on screen. The filter keeps
/// working on `Alt+g` either way.
const WATCH_PILLS_MIN_HEIGHT: usize = 12;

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
    let symbols = watchlist_view(state);
    let total = symbols.len();
    let mut lines = watchlist_head(area, total, watchlist_loaded(state), state, theme);

    // The legend, plus one key-hint row while focused, stay pinned to the
    // bottom so scrolling never hides the meaning of the glyphs.
    let legend: &[&str] = if text_width(WATCH_LEGEND) <= width {
        &[WATCH_LEGEND]
    } else {
        &WATCH_LEGEND_NARROW
    };
    let footer_rows = legend.len() + usize::from(focused);
    let body_rows = height
        .saturating_sub(lines.len().saturating_add(footer_rows))
        .max(1);
    let scroll = watch_scroll(total, pane, body_rows);
    lines[0] = header_line(&watchlist_heading(total, scroll, width), width, theme);
    // Only the visible rows are built: with the universe tape loaded, a row
    // carries a 24-cell sparkline, and 760 of them per frame blew the budget.
    for (index, symbol) in symbols.iter().enumerate().skip(scroll).take(body_rows) {
        let row = watch_row(state, symbol);
        lines.push(watch_row_line(
            &row,
            index,
            pane,
            state.is_starred(row.symbol),
            width,
            theme,
        ));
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

/// The fixed rows above the symbol list: heading, feed status, filter pills and
/// the column header.
///
/// The heading is written with a zero scroll offset because the usable body
/// height, and with it the real offset, is only known after these rows exist;
/// the caller rewrites line 0 once it has them.
fn watchlist_head(
    area: Rect,
    total: usize,
    loaded: usize,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);

    let mut lines = vec![header_line(
        &watchlist_heading(total, 0, width),
        width,
        theme,
    )];
    if state.data().live.active {
        // The tape spans venues: quoting one of them would name whichever
        // ticker happened to arrive last.
        let venues: std::collections::BTreeSet<_> = state
            .data()
            .live
            .quotes
            .values()
            .map(|quote| quote.venue)
            .collect();
        let venue_tag = if state.data().live.tape || venues.len() > 1 {
            "TAPE"
        } else {
            state.data().live.venue.map_or("WS", provider_label)
        };
        lines.push(Line::from(vec![
            Span::styled(
                "● LIVE ",
                theme.style(ColorRole::Up).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                elide(
                    &format!("{venue_tag} · {loaded} live"),
                    width.saturating_sub(7),
                ),
                theme.style(ColorRole::Muted),
            ),
        ]));
    } else if loaded == 0 {
        lines.push(muted_line("no quote feed", width, theme));
    } else {
        lines.push(muted_line(&format!("{loaded} with candles"), width, theme));
    }
    if width >= 20 && height >= WATCH_PILLS_MIN_HEIGHT {
        // Brackets cost two cells per pill. Narrow panes drop them so `[EQ]` is not clipped.
        let bracketed: usize = WatchFilter::ALL
            .iter()
            .map(|filter| filter.label().len() + 3)
            .sum();
        let brackets = bracketed <= width;
        let mut spans = Vec::with_capacity(WatchFilter::ALL.len() * 2);
        for filter in WatchFilter::ALL {
            let style = if filter == state.watch_filter() {
                theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD)
            } else {
                theme.style(ColorRole::Muted)
            };
            let text = if brackets {
                format!("[{}]", filter.label())
            } else {
                filter.label().to_owned()
            };
            spans.push(Span::styled(text, style));
            spans.push(Span::styled(" ", theme.style(ColorRole::Muted)));
        }
        lines.push(Line::from(spans));
    }
    if height >= 3 {
        // Four leading cells match a row's marker, star, glyph, and space, so the
        // right-aligned columns line up with their values.
        let table = if width >= 40 {
            format!("    {:<8}{:>12}{:>8}  SPARK", "SYMBOL", "LAST", "CHG")
        } else if width >= 29 {
            format!("    {:<8}{:>10}{:>7}", "SYMBOL", "LAST", "CHG")
        } else if width >= WATCH_CHANGE_WIDTH {
            format!("    {:<8}{:>7}", "SYMBOL", "CHG")
        } else {
            "    SYMBOL".to_owned()
        };
        lines.push(muted_line(&table, width, theme));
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

/// The first row the viewport draws.
///
/// The watchlist is longer than any pane, so the selected row drives the
/// window: the offset moves down just enough to keep it on screen, and back up
/// when the selection is above it. Without a selection the pane's own scroll
/// offset applies unchanged.
fn watch_scroll(rows: usize, pane: &PaneState, body_rows: usize) -> usize {
    let last_row = rows.saturating_sub(1);
    let manual = usize::from(pane.scroll).min(last_row);
    let Some(selected) = pane.selected_row.map(|row| usize::from(row).min(last_row)) else {
        return manual;
    };
    let body_rows = body_rows.max(1);
    if selected < manual {
        selected
    } else if selected >= manual.saturating_add(body_rows) {
        selected + 1 - body_rows
    } else {
        manual
    }
}

/// Renders one watchlist row at the widest tier that fits.
fn watch_row_line(
    row: &WatchRow,
    index: usize,
    pane: &PaneState,
    starred: bool,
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

    let star = if starred { "★" } else { " " };
    let body_prefix = if width >= 40 {
        let last_txt = format!("{:>12}", elide(&last, 12));
        let chg_txt = format!("{:>8}", elide(&change, 8));
        // The wide row is marker + star + glyph + 31 cells of fixed columns, so the
        // sparkline gets the rest; 34 fixed cells in all.
        let spark_width = width.saturating_sub(34);
        let spark_txt = row.sparkline.as_deref().map_or_else(
            || " ".repeat(spark_width),
            |text| format!("{:<spark_width$}", elide(text, spark_width)),
        );
        let sym_txt = format!(" {:<8}", row.symbol);
        let marker = if selected { "▸" } else { " " };
        let last_style = if selected {
            selection_style(theme).add_modifier(Modifier::BOLD)
        } else if row.last.is_some() {
            theme.bright_style()
        } else {
            theme.style(ColorRole::Muted)
        };
        let spark_style = if selected {
            selection_style(theme)
        } else if row.last.is_some() {
            theme.movement_style(row.movement)
        } else {
            theme.style(ColorRole::Muted)
        };
        return Line::from(vec![
            Span::styled(format!("{marker}{star}"), base),
            Span::styled(glyph.to_owned(), movement_style),
            Span::styled(sym_txt, base),
            Span::styled(last_txt, last_style),
            Span::styled(chg_txt, movement_style),
            Span::styled("  ", base),
            Span::styled(spark_txt, spark_style),
        ]);
    } else if width >= 29 {
        let last = elide(&last, 10);
        // The change column is 7 cells here, because the star slot takes one more.
        let change = elide(&change, 7);
        format!(" {:<8}{last:>10}{change:>7}", row.symbol)
    } else if width >= WATCH_CHANGE_WIDTH {
        let change = elide(&change, 7);
        format!(" {:<8}{change:>7}", row.symbol)
    } else {
        format!(" {:<8}", row.symbol)
    };

    let marker = if selected { "▸" } else { " " };
    Line::from(vec![
        Span::styled(format!("{marker}{star}"), base),
        Span::styled(glyph.to_owned(), movement_style),
        Span::styled(body_prefix, base),
    ])
}

// ---------------------------------------------------------------------------
// Chart
// ---------------------------------------------------------------------------

/// Renders the chart body, choosing the HD half-block/Braille engine, the
/// classic ASCII reference chart, or a compact sparkline fallback.
fn chart_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    if state.data().mtf.enabled {
        return mtf_grid_lines(area, pane, state, theme);
    }

    let Some(response) = state.data().candles.as_ref() else {
        return chart_placeholder_lines(area, pane, state, theme, "No closed candles loaded.");
    };
    let candles = chart_candles(response);
    if candles.is_empty() {
        return chart_placeholder_lines(area, pane, state, theme, "No closed candles loaded.");
    }

    if state.chart_style().is_matrix() {
        return matrix_chart_lines(area, pane, state, theme, &candles, response);
    }

    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let footer_rows = usize::from(is_focused(pane, state));
    let show_hud = width >= 46 && height >= 14;
    let header_rows = 1 + usize::from(show_hud);

    if state.chart_style() == ChartStyle::ClassicAscii {
        let chart_height = height.saturating_sub(2 + header_rows + footer_rows);
        if width >= 30 && chart_height >= 10 {
            return full_chart_lines(area, pane, state, theme, response, &candles);
        }
        return compact_chart_lines(area, pane, state, theme, response, &candles);
    }

    let plot_height = height.saturating_sub(header_rows + footer_rows);
    if width >= 26 && plot_height >= 6 {
        return hd_chart_lines(
            area,
            pane,
            state,
            theme,
            response,
            &candles,
            show_hud,
            plot_height,
        );
    }

    compact_chart_lines(area, pane, state, theme, response, &candles)
}

/// Renders the high-resolution HD candlestick / Braille chart with live HUD.
#[allow(clippy::too_many_arguments)]
fn hd_chart_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
    response: &CandlesResponse,
    candles: &[ChartCandle],
    show_hud: bool,
    plot_height: usize,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);

    let style_mode = state.chart_style();
    let overlays = state.overlay_preset();
    // The view scale is applied before the renderer sees the data, so the
    // header, the HUD and the plot all describe the same columns.
    let aggregated = aggregate_columns(candles, pane.chart_scale().bars());
    let drawn: &[ChartCandle] = &aggregated;
    let heading = format!(
        "{} · [{}] · [{}]",
        chart_header_text(
            response,
            candles.len(),
            drawn,
            pane.scroll,
            pane.chart_scale(),
            width.saturating_sub(AXIS_WIDTH).max(12),
        ),
        style_mode.label(),
        overlays.label()
    );
    let mut lines = vec![header_line(&heading, width, theme)];

    if show_hud {
        lines.push(chart_hud_line(
            drawn,
            state.data().indicators.as_ref(),
            overlays,
            state.data().mtf.crosshair_time_ms,
            width,
            theme,
        ));
    }

    let body = render_hd_market_chart(
        &HdChartParams {
            candles: drawn,
            indicators: state.data().indicators.as_ref(),
            style: style_mode,
            overlays,
            width,
            height: plot_height,
            pan_offset: usize::from(pane.scroll),
            precision: 2,
            crosshair_time_ms: state.data().mtf.crosshair_time_ms,
        },
        theme,
    );
    if body.is_empty() {
        return chart_placeholder_lines(
            area,
            pane,
            state,
            theme,
            "No bars in the selected window.",
        );
    }
    lines.extend(body);

    if focused && lines.len() < height {
        push_footer(
            &mut lines,
            "focused · f MTF grid · ,/. crosshair · c style · o overlays · z zoom",
            width,
            theme,
        );
    }
    lines
}

/// Renders the synchronized 2×2 multi-timeframe chart grid (`1m | 15m` over `1h | 4h`).
#[allow(clippy::too_many_lines)]
fn mtf_grid_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let focused = is_focused(pane, state);
    let mtf = &state.data().mtf;
    let footer_rows = usize::from(focused && height >= 8);

    let cross_badge = mtf.crosshair_time_ms.map_or_else(
        || "no crosshair".to_owned(),
        |ms| {
            Timestamp::from_millisecond(ms)
                .map_or_else(|_| "synced".to_owned(), |ts| ts.to_string())
        },
    );
    let top_header = format!(
        "MTF 2×2 · {} · [{}] · {}",
        mtf.symbol,
        state.chart_style().label(),
        cross_badge
    );
    let mut out = vec![header_line(&top_header, width, theme)];

    if width < 56 || height < 14 {
        let tf_list: String = mtf
            .timeframes
            .iter()
            .map(|tf| timeframe_label(*tf))
            .collect::<Vec<_>>()
            .join(" | ");
        out.push(muted_line(&format!("TFs: {tf_list}"), width, theme));
        if let Some(resp) = state.data().candles.as_ref() {
            let candles = chart_candles(resp);
            if !candles.is_empty() {
                let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
                let spark_w = width.saturating_sub(2).max(4);
                let start = closes.len().saturating_sub(spark_w);
                out.push(Line::from(Span::styled(
                    render_sparkline(&closes[start..], false),
                    theme.style(ColorRole::Up),
                )));
            }
        } else {
            out.push(muted_line("Expand pane or run :mtf BTC/USD", width, theme));
        }
        if focused && out.len() < height {
            push_footer(&mut out, "f MTF off · ,/. crosshair · z zoom", width, theme);
        }
        return out;
    }

    let body_rows = height.saturating_sub(1 + footer_rows);
    let left_w = width.saturating_sub(3) / 2;
    let right_w = width.saturating_sub(3).saturating_sub(left_w);
    let top_h = body_rows.saturating_sub(1) / 2;
    let bot_h = body_rows.saturating_sub(1).saturating_sub(top_h);
    let border_style = theme.style(ColorRole::Border);

    let render_pair =
        |tf_a: Timeframe, tf_b: Timeframe, tile_h: usize, out: &mut Vec<Line<'static>>| {
            let left_lines = mtf_tile_lines(tf_a, left_w, tile_h, state, theme);
            let right_lines = mtf_tile_lines(tf_b, right_w, tile_h, state, theme);
            for row_idx in 0..tile_h {
                let l = left_lines.get(row_idx).cloned().unwrap_or_default();
                let r = right_lines.get(row_idx).cloned().unwrap_or_default();
                let mut spans = fit_line_to_width(l, left_w, theme.surface_style());
                spans.push(Span::styled(" │ ", border_style));
                spans.extend(fit_line_to_width(r, right_w, theme.surface_style()));
                out.push(Line::from(spans));
            }
        };

    render_pair(mtf.timeframes[0], mtf.timeframes[1], top_h, &mut out);
    let h_sep = format!("{}─┼─{}", "─".repeat(left_w), "─".repeat(right_w));
    out.push(Line::from(Span::styled(h_sep, border_style)));
    render_pair(mtf.timeframes[2], mtf.timeframes[3], bot_h, &mut out);

    if focused && out.len() < height {
        push_footer(
            &mut out,
            "focused · f single chart · ,/. step crosshair · c style · :mtf <sym> · z zoom",
            width,
            theme,
        );
    }
    out
}

/// Renders one timeframe quadrant of the 2×2 MTF grid.
fn mtf_tile_lines(
    timeframe: Timeframe,
    tile_w: usize,
    tile_h: usize,
    state: &AppState,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    if tile_h == 0 || tile_w == 0 {
        return Vec::new();
    }
    let mtf = &state.data().mtf;
    let pane_data = mtf.pane_for(timeframe);
    let tf_tag = timeframe_label(timeframe).to_ascii_uppercase();

    let Some(data) = pane_data else {
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!("[{tf_tag}] "),
                theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(mtf.symbol.clone(), theme.style(ColorRole::Muted)),
        ])];
        if tile_h > 1 {
            lines.push(muted_line("No bars for timeframe", tile_w, theme));
        }
        return lines;
    };

    let candles = chart_candles(&data.response);
    if candles.is_empty() {
        return vec![Line::from(vec![
            Span::styled(format!("[{tf_tag}] "), theme.style(ColorRole::Accent)),
            Span::styled("empty", theme.style(ColorRole::Muted)),
        ])];
    }

    let focused_candle = mtf
        .crosshair_time_ms
        .and_then(|ms| candle_at_time(&candles, ms).map(|(_, c)| c))
        .unwrap_or_else(|| &candles[candles.len() - 1]);
    let is_up = focused_candle.close >= focused_candle.open;
    let delta_style = theme.style(if is_up {
        ColorRole::Up
    } else {
        ColorRole::Down
    });
    let title_line = Line::from(vec![
        Span::styled(
            format!("[{tf_tag}] "),
            theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("C:{} ", format_terminal_price(Some(focused_candle.close))),
            delta_style.add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "H:{} L:{}",
                format_terminal_price(Some(focused_candle.high)),
                format_terminal_price(Some(focused_candle.low))
            ),
            theme.style(ColorRole::Muted),
        ),
    ]);

    let mut lines = vec![title_line];
    let plot_h = tile_h.saturating_sub(1);
    if tile_w >= 26 && plot_h >= 6 {
        let style = match state.chart_style() {
            ChartStyle::ClassicAscii => ChartStyle::HdCandle,
            other => other,
        };
        let chart = render_hd_market_chart(
            &HdChartParams {
                candles: &candles,
                indicators: data.indicators.as_ref(),
                style,
                overlays: state.overlay_preset(),
                width: tile_w,
                height: plot_h,
                pan_offset: 0,
                precision: 2,
                crosshair_time_ms: mtf.crosshair_time_ms,
            },
            theme,
        );
        if !chart.is_empty() {
            lines.extend(chart);
            return lines;
        }
    }

    if lines.len() < tile_h {
        let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
        let spark_w = tile_w.saturating_sub(1).max(4);
        let start = closes.len().saturating_sub(spark_w);
        lines.push(Line::from(Span::styled(
            render_sparkline(&closes[start..], false),
            delta_style,
        )));
    }
    lines
}

/// Truncates and right-pads a [`Line`] so horizontally tiled spans align cleanly.
fn fit_line_to_width(line: Line<'static>, width: usize, fill_style: Style) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut used = 0usize;
    for span in line.spans {
        if used >= width {
            break;
        }
        let span_w = span.width();
        if used + span_w <= width {
            used += span_w;
            out.push(span);
        } else {
            let sliced = truncate_to_width(span.content.as_ref(), width - used);
            let sw = text_width(&sliced);
            if sw > 0 {
                used += sw;
                out.push(Span::styled(sliced, span.style));
            }
            break;
        }
    }
    if used < width {
        out.push(Span::styled(" ".repeat(width - used), fill_style));
    }
    out
}

/// Builds the OHLCV + indicator telemetry bar beneath the chart title.
fn chart_hud_line(
    candles: &[ChartCandle],
    indicators: Option<&ap_strategy::IndicatorSnapshot>,
    overlays: OverlayPreset,
    crosshair_time_ms: Option<i64>,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let (idx, last) =
        if let Some(hit) = crosshair_time_ms.and_then(|ms| candle_at_time(candles, ms)) {
            hit
        } else {
            let Some(last) = candles.last() else {
                return Line::default();
            };
            (candles.len().saturating_sub(1), last)
        };
    let is_up = last.close >= last.open;
    let price_style = theme.style(if is_up {
        ColorRole::Up
    } else {
        ColorRole::Down
    });
    let mut spans = vec![
        Span::styled("O ", theme.style(ColorRole::Muted)),
        Span::styled(
            format_terminal_price(Some(last.open)),
            theme.style(ColorRole::Fg),
        ),
        Span::styled("  H ", theme.style(ColorRole::Muted)),
        Span::styled(
            format_terminal_price(Some(last.high)),
            theme.style(ColorRole::Fg),
        ),
        Span::styled("  L ", theme.style(ColorRole::Muted)),
        Span::styled(
            format_terminal_price(Some(last.low)),
            theme.style(ColorRole::Fg),
        ),
        Span::styled("  C ", theme.style(ColorRole::Muted)),
        Span::styled(
            format_terminal_price(Some(last.close)),
            price_style.add_modifier(Modifier::BOLD),
        ),
    ];

    if let Some(snapshot) = indicators {
        if matches!(overlays, OverlayPreset::TrendEma | OverlayPreset::FullSuite) {
            if let Some(ema20) = snapshot.ema20.get(idx).and_then(|v| *v) {
                spans.push(Span::styled("  │  EMA20 ", theme.style(ColorRole::Muted)));
                spans.push(Span::styled(
                    format_terminal_price(Some(ema20)),
                    theme.info_style(),
                ));
            }
            if let Some(ema50) = snapshot.ema50.get(idx).and_then(|v| *v) {
                spans.push(Span::styled("  EMA50 ", theme.style(ColorRole::Muted)));
                spans.push(Span::styled(
                    format_terminal_price(Some(ema50)),
                    theme.style(ColorRole::Warn),
                ));
            }
        }
        if let Some(rsi) = snapshot.rsi14.get(idx).and_then(|v| *v) {
            spans.push(Span::styled("  RSI ", theme.style(ColorRole::Muted)));
            let rsi_role = if rsi >= 70.0 {
                ColorRole::Down
            } else if rsi <= 30.0 {
                ColorRole::Up
            } else {
                ColorRole::Fg
            };
            spans.push(Span::styled(format!("{rsi:.1}"), theme.style(rsi_role)));
        }
        if let Some(adx) = snapshot.adx14.get(idx).and_then(|v| *v) {
            spans.push(Span::styled("  ADX ", theme.style(ColorRole::Muted)));
            spans.push(Span::styled(
                format!("{adx:.1}"),
                theme.style(ColorRole::Accent),
            ));
        }
    }

    let total: usize = spans.iter().map(Span::width).sum();
    if total <= width {
        Line::from(spans)
    } else {
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        muted_line(&text, width, theme)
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

    let heading = chart_header_text(
        response,
        candles.len(),
        candles,
        pane.scroll,
        pane.chart_scale(),
        width,
    );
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
        bars_per_column: pane.chart_scale().bars(),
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

    // The sparkline shows the same columns the header describes.
    let aggregated = aggregate_columns(candles, pane.chart_scale().bars());
    let drawn: &[ChartCandle] = &aggregated;
    let heading = chart_header_text(
        response,
        candles.len(),
        drawn,
        pane.scroll,
        pane.chart_scale(),
        width,
    );
    let mut lines = vec![header_line(&heading, width, theme)];

    if height > lines.len() {
        lines.push(last_price_line(drawn, width, theme));
    }
    if height > lines.len() {
        lines.push(muted_line(&range_text(drawn), width, theme));
    }
    if height > lines.len() {
        let closes: Vec<f64> = drawn.iter().map(|candle| candle.close).collect();
        let spark_width = width.saturating_sub(1).max(4);
        let start = closes.len().saturating_sub(spark_width);
        let change = window_change(drawn);
        lines.push(Line::from(Span::styled(
            render_sparkline(&closes[start..], false),
            theme.movement_style(movement_of(change)),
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
        // The chart never invents a series: it draws closed bars from the store
        // and bars the live feed streams. Saying which one is missing is the
        // difference between "broken" and "not subscribed" (D-088, D-089).
        let why = if state.data().live.tape {
            "The tape builds one 1m bar per symbol; this one fills a minute at a time."
        } else if state.data().live.active {
            "The live feed fills this symbol one closed bar at a time."
        } else {
            "Enter on a watchlist row, or :candles <symbol>"
        };
        lines.push(muted_line(why, width, theme));
    }
    if height > lines.len() && state.data().live.tape {
        lines.push(muted_line(
            "Every symbol on the tape is folded from its own quotes; no extra feed needed.",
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

/// The Markets chart as a plain-ASCII matrix export, with the toast label, when the
/// matrix style is active and candles are loaded (`y`).
///
/// It uses the pane's candles and window, with six rows, so a copy does not depend
/// on the pane height. Strict ASCII is on, so every line is 7-bit.
#[must_use]
pub fn copyable_matrix(state: &AppState) -> Option<(String, String)> {
    if !state.chart_style().is_matrix() {
        return None;
    }
    let response = state.data().candles.as_ref()?;
    let candles = chart_candles(response);
    let model = build_price_matrix_model(
        &response.symbol,
        timeframe_label(response.timeframe),
        &candles,
        None,
        state.matrix_window().bars(),
        6,
        true,
    )?;
    let label = format!(
        "{}-bar {} ASCII chart",
        model.columns.len(),
        response.symbol
    );
    Some((label, model.copyable_ascii))
}

/// Renders the multi-row block matrix or single-row ribbon (`ChartStyle::PriceMatrix` /
/// `ChartStyle::PriceRibbon`), reusing the chart heading so the pane reads the same.
fn matrix_chart_lines(
    area: Rect,
    pane: &PaneState,
    state: &AppState,
    theme: &ResolvedTheme,
    candles: &[ChartCandle],
    response: &CandlesResponse,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let footer_rows = usize::from(is_focused(pane, state));
    let mode = if state.chart_style() == ChartStyle::PriceRibbon {
        MatrixMode::Ribbon
    } else {
        MatrixMode::Matrix
    };
    let show_volume = state.matrix_volume();
    let body_height = height.saturating_sub(1 + footer_rows);
    let volume_rows = usize::from(show_volume && body_height > 3);
    let matrix_rows = if mode == MatrixMode::Ribbon {
        1
    } else {
        body_height.saturating_sub(volume_rows + 1).clamp(2, 8)
    };

    let Some(model) = build_price_matrix_model(
        &response.symbol,
        timeframe_label(response.timeframe),
        candles,
        None,
        state.matrix_window().bars(),
        matrix_rows,
        false,
    ) else {
        return chart_placeholder_lines(area, pane, state, theme, "No closed candles loaded.");
    };

    // The price matrix keeps one bar per cell regardless of the chart scale.
    let mut heading =
        chart_header_text(response, candles.len(), candles, 0, ChartScale::ONE, width);
    let _ = write!(
        heading,
        " · [{}] [{}]{}",
        state.chart_style().label(),
        state.matrix_window().label(),
        if show_volume { " [VOL]" } else { "" }
    );
    let mut lines = vec![header_line(&heading, width, theme)];
    lines.extend(render_price_matrix(
        &model,
        width,
        body_height.saturating_sub(1),
        MatrixRender {
            mode,
            show_volume,
            cursor: state.matrix_cursor(),
        },
        theme,
    ));
    lines.truncate(height.saturating_sub(footer_rows));
    lines
}

/// Builds the chart heading: symbol, timeframe, bar count, and pan offset.
fn chart_header_text(
    response: &CandlesResponse,
    source_bars: usize,
    candles: &[ChartCandle],
    scroll: u16,
    scale: ChartScale,
    width_cols: usize,
) -> String {
    let timeframe = timeframe_label(response.timeframe);
    let mut heading = if response.timeframe == Timeframe::S1 {
        // No venue serves 1 s history: the series is built locally from the
        // trade prints (D-074), so the header says where it starts instead of
        // implying a venue's window.
        // The start of the stored series, not of the visible slice: a pan
        // must not move the claim about when the local build began.
        let since = response.candles.first().map_or_else(
            || "now".to_owned(),
            |candle| utc_hhmmss(candle.time.as_millisecond()),
        );
        format!(
            "CHART · {} · S1 · trades since {since} (local) · {source_bars} bars",
            response.symbol
        )
    } else if scale.bars() > 1 {
        format!(
            "CHART · {} · {timeframe} {scale} · {source_bars} bars",
            response.symbol
        )
    } else {
        format!(
            "CHART · {} · {timeframe} · {source_bars} bars",
            response.symbol
        )
    };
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
    if let Some(note) = chart_scale_note(source_bars, scale, response.timeframe, width_cols) {
        let _ = write!(heading, " · {note}");
    }
    heading
}

/// The `HH:MM:SSZ` clock of one bar open, for headers that name an instant.
fn utc_hhmmss(millis: i64) -> String {
    let second = millis.div_euclid(1_000).rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}Z",
        second / 3_600,
        (second % 3_600) / 60,
        second % 60
    )
}

/// The view-scale note: how many columns the loaded history makes, how many of
/// them the pane shows, and the wall-clock span that visible part covers.
fn chart_scale_note(
    len: usize,
    scale: ChartScale,
    timeframe: Timeframe,
    width_cols: usize,
) -> Option<String> {
    if scale.bars() <= 1 || len == 0 {
        return None;
    }
    let columns = len.div_ceil(scale.bars());
    let visible = columns.min(width_cols.max(1));
    // A saturating product keeps an absurd history from wrapping the label.
    let span_ms = i64::try_from(visible)
        .unwrap_or(i64::MAX)
        .saturating_mul(i64::try_from(scale.bars()).unwrap_or(i64::MAX))
        .saturating_mul(timeframe_millis(timeframe));
    let shown = if visible < columns {
        format!("{visible} of {columns} cols")
    } else {
        format!("{columns} cols")
    };
    Some(format!("{shown} · {} seen", span_label(span_ms)))
}

/// The wall-clock span `millis` covers, in the compact form the header uses.
fn span_label(millis: i64) -> String {
    if millis < 60_000 {
        return if millis % 1_000 == 0 {
            format!("{}s", millis / 1_000)
        } else {
            format!("{millis}ms")
        };
    }
    let minutes = millis / 60_000;
    match minutes {
        0 => format!("{millis}ms"),
        m if m < 60 => format!("{m}m"),
        m => {
            let hours = m / 60;
            let rest = m % 60;
            if rest == 0 {
                format!("{hours}h")
            } else {
                format!("{hours}h{rest}m")
            }
        }
    }
}

/// The wall-clock length of one bar at `timeframe`.
fn timeframe_millis(timeframe: Timeframe) -> i64 {
    match timeframe {
        Timeframe::M1 => 60_000,
        Timeframe::M5 => 300_000,
        Timeframe::M15 => 900_000,
        Timeframe::H1 => 3_600_000,
        Timeframe::H4 => 14_400_000,
        Timeframe::D1 => 86_400_000,
        _ => 0,
    }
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

/// What one row of the ladder holds at a given pane width.
///
/// The price is the last thing to go: a level without its price says nothing. The
/// size comes second, and the depth bar takes the room that is left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LadderRow {
    price: bool,
    size: bool,
    /// Blank cells before the bar.
    gap: usize,
    /// Cells of the depth bar; none when there is no room for a readable one.
    bar: usize,
}

impl LadderRow {
    const TAG: usize = 4;
    const PRICE: usize = 10;
    const SIZE: usize = 9;
    const BARS: std::ops::RangeInclusive<usize> = 3..=20;

    fn for_width(width: usize) -> Self {
        let with_price = Self::TAG + Self::PRICE;
        let with_size = with_price + Self::SIZE;
        let price = width >= with_price;
        let size = width >= with_size + 2 + Self::BARS.start();
        let (text, gap) = match (price, size) {
            (_, true) => (with_size, 2),
            (true, false) => (with_price, 1),
            (false, false) => (Self::TAG, 0),
        };
        let room = width.saturating_sub(text + gap);
        let bar = if room < *Self::BARS.start() {
            0
        } else {
            room.min(*Self::BARS.end())
        };
        Self {
            price,
            size,
            gap,
            bar,
        }
    }

    /// The row of level `tag`, with `bar` drawn at [`Self::bar`] cells.
    fn line(
        self,
        ask: bool,
        tag: &str,
        (price, price_style): (&str, Style),
        size: &str,
        bar: String,
        theme: &ResolvedTheme,
    ) -> Line<'static> {
        let colour = theme.style(if ask { ColorRole::Down } else { ColorRole::Up });
        let mut spans = vec![Span::styled(format!("{tag:<4}"), colour)];
        if self.price {
            let price = elide(price, Self::PRICE);
            spans.push(Span::styled(format!("{price:>10}"), price_style));
        }
        if self.size {
            let size = elide(size, Self::SIZE);
            spans.push(Span::styled(
                format!("{size:>9}"),
                theme.style(ColorRole::Muted),
            ));
        }
        spans.push(Span::raw(" ".repeat(self.gap)));
        spans.push(Span::styled(bar, colour));
        Line::from(spans)
    }
}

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
        .map_or(state.data().mtf.symbol.as_str(), |response| {
            response.symbol.as_str()
        });
    let live_book = state
        .data()
        .live
        .book_for(symbol)
        .or_else(|| state.data().live.books.values().next());

    if let Some(book) = live_book {
        return live_order_book_lines(area, pane, book, focused, theme);
    }

    let display_symbol = state
        .data()
        .candles
        .as_ref()
        .map_or("--", |response| response.symbol.as_str());

    // B-46: describe placeholder bars honestly as SCHEMATIC instead of a
    // fictitious L2 feed. When the full heading fits (32 cells for BTC/USD),
    // keep it on one line; otherwise stack "ORDER BOOK" and "SCHEMATIC
    // LADDER" so both the pane identity and the disclaimer stay readable.
    let full_heading = format!("ORDER BOOK · {display_symbol} · SCHEMATIC");
    let compact_heading = format!("ORDER BOOK · {display_symbol} SCHEMATIC");
    let mut lines = Vec::new();
    if full_heading.len() <= width || compact_heading.len() <= width {
        let mut heading = if full_heading.len() <= width {
            full_heading
        } else {
            compact_heading
        };
        if pane.scroll > 0 {
            let _ = write!(heading, " · scroll {}", pane.scroll);
        }
        lines.push(header_line(&heading, width, theme));
    } else {
        let mut heading = "ORDER BOOK".to_owned();
        if pane.scroll > 0 {
            let _ = write!(heading, " · scroll {}", pane.scroll);
        }
        lines.push(header_line(&heading, width, theme));
        lines.push(header_line("SCHEMATIC LADDER", width, theme));
    }

    let footer_rows = 1;
    let show_columns = height >= 12 && LadderRow::for_width(width).size;
    if show_columns && height > lines.len() + footer_rows {
        lines.push(muted_line(
            &format!("{:<4}{:>10}{:>9}  DEPTH", "SIDE", "PRICE", "SIZE"),
            width,
            theme,
        ));
    }

    let section_rows = usize::from(height >= 8);
    let remaining = height.saturating_sub(lines.len() + footer_rows + 1 + 2 * section_rows);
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
        lines.push(Line::from(Span::styled(
            elide("--- SPREAD --  ·  -- bps ---", width),
            theme.surface_alt_style().add_modifier(Modifier::BOLD),
        )));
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
        // B-46: at 80×24 the Order Book has only 18 inner cells, so the long
        // disclaimer was elided after "schema…". Keep the explicit no-feed
        // disclaimer intact; the narrow heading already reads SCHEMATIC.
        let footer = if footer.len() <= width {
            footer
        } else if focused {
            if pane.scroll > 0 {
                format!("focused · s{}", pane.scroll)
            } else {
                "focused · no depth".to_owned()
            }
        } else if pane.scroll > 0 {
            format!("no depth feed · s{}", pane.scroll)
        } else {
            "no depth feed".to_owned()
        };
        push_footer(&mut lines, &footer, width, theme);
    }

    lines
}

/// Renders a live L2 order book fed by WebSocket snapshots and deltas.
fn live_order_book_lines(
    area: Rect,
    pane: &PaneState,
    book: &crate::state::LiveOrderBook,
    focused: bool,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let mut heading = format!(
        "ORDER BOOK · {} · LIVE L2 ({})",
        book.symbol,
        provider_label(book.venue)
    );
    if pane.scroll > 0 {
        let _ = write!(heading, " · scroll {}", pane.scroll);
    }
    let mut lines = vec![header_line(&heading, width, theme)];

    let footer_rows = 1;
    let show_columns = height >= 12 && LadderRow::for_width(width).size;
    if show_columns && height > lines.len() + footer_rows {
        lines.push(muted_line(
            &format!("{:<4}{:>10}{:>9}  DEPTH", "SIDE", "PRICE", "SIZE"),
            width,
            theme,
        ));
    }

    let section_rows = usize::from(height >= 8);
    let remaining = height.saturating_sub(lines.len() + footer_rows + 1 + 2 * section_rows);
    let per_side = (remaining / 2).min(MAX_BOOK_LEVELS);
    let offset = usize::from(pane.scroll);

    let depth = build_depth_model(
        &book
            .bids
            .iter()
            .map(|level| DepthLevel {
                price: decimal_as_f64(&level.price.amount()),
                qty: decimal_as_f64(&level.qty.amount()),
            })
            .collect::<Vec<_>>(),
        &book
            .asks
            .iter()
            .map(|level| DepthLevel {
                price: decimal_as_f64(&level.price.amount()),
                qty: decimal_as_f64(&level.qty.amount()),
            })
            .collect::<Vec<_>>(),
    );

    if per_side > 0 {
        if section_rows > 0 {
            lines.push(side_header("ASKS", ColorRole::Down, width, theme));
        }
        let asks_slice: Vec<_> = book.asks.iter().skip(offset).take(per_side).collect();
        for (rev_idx, level) in asks_slice.iter().rev().enumerate() {
            let rank = asks_slice.len().saturating_sub(rev_idx);
            let absolute = offset + asks_slice.len().saturating_sub(rev_idx).saturating_sub(1);
            lines.push(live_book_level_line(
                true,
                rank,
                level,
                depth.ask_fill(absolute),
                offset,
                width,
                theme,
            ));
        }

        let summary = summary_text(&depth);
        let gauge_width = width.saturating_sub(text_width(&summary) + 2).min(24);
        let mut spread_spans = vec![Span::styled(
            elide(&summary, width),
            theme.surface_alt_style().add_modifier(Modifier::BOLD),
        )];
        if gauge_width >= 4 {
            spread_spans.push(Span::styled("  ", theme.style(ColorRole::Muted)));
            spread_spans.push(Span::styled(
                cumulative_bar(depth.bid_pct / 100.0, gauge_width),
                theme.style(ColorRole::Up),
            ));
        }
        lines.push(Line::from(spread_spans));

        if section_rows > 0 {
            lines.push(side_header("BIDS", ColorRole::Up, width, theme));
        }
        for (idx, level) in book.bids.iter().skip(offset).take(per_side).enumerate() {
            lines.push(live_book_level_line(
                false,
                idx + 1,
                level,
                depth.bid_fill(offset + idx),
                offset,
                width,
                theme,
            ));
        }
    }

    if height > lines.len() {
        let footer = if focused {
            "focused · live WS L2 depth · z zoom".to_owned()
        } else {
            format!("{} bids / {} asks · live", book.bids.len(), book.asks.len())
        };
        push_footer(&mut lines, &footer, width, theme);
    }

    lines
}

fn live_book_level_line(
    ask: bool,
    rank: usize,
    level: &ap_data::BookLevel,
    fill: f64,
    offset: usize,
    width: usize,
    theme: &ResolvedTheme,
) -> Line<'static> {
    let row = LadderRow::for_width(width);
    let side = if ask { 'a' } else { 'b' };
    row.line(
        ask,
        &format!("{side}{}", rank + offset),
        (&level.price.to_string(), theme.bright_style()),
        &level.qty.to_string(),
        cumulative_bar(fill, row.bar),
        theme,
    )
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
    let row = LadderRow::for_width(width);
    let side = if ask { 'a' } else { 'b' };
    let value = f64::from(u16::try_from(value).unwrap_or(u16::MAX));
    let max = f64::from(u16::try_from(max).unwrap_or(u16::MAX));
    row.line(
        ask,
        &format!("{side}{}", level + offset),
        ("--", theme.style(ColorRole::Muted)),
        "--",
        render_density_gauge(value, max, row.bar, false),
        theme,
    )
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
        "News feed unconfigured.",
        "Connect a news provider to load verified headlines.",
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
        "Feed unconfigured.",
        "No calendar provider; all times UTC.",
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
        lines.push(muted_line("Feed: not configured", width, theme));
    }
    if focused && height > lines.len() {
        push_footer(&mut lines, "focused · no feed configured", width, theme);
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
pub(crate) fn timeframe_label(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::S1 => "1s",
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "?",
    }
}

/// The uppercase label of a market-data venue.
fn provider_label(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Hyperliquid => "HYPERLIQUID",
        ProviderId::Kraken => "KRAKEN",
        ProviderId::Coinbase => "COINBASE",
        ProviderId::YahooFinance => "YAHOO",
        _ => "VENUE",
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{
        chart_candles, chart_header_text, chart_scale_note, span_label, timeframe_millis,
        watch_scroll,
    };
    use crate::state::{PaneId, PaneState};
    use crate::widgets::chart::ChartScale;
    use ap_core::enums::Timeframe;

    #[test]
    fn an_s1_header_says_when_the_local_series_began() {
        use ap_api::CandlesResponse;
        use ap_core::enums::ProviderId;
        use std::str::FromStr;

        use ap_core::money::{Price, Qty};
        use ap_core::types::Candle;

        let candle = |second: i64| Candle {
            time: jiff::Timestamp::from_millisecond(1_766_000_000_000 + second * 1_000)
                .expect("timestamp"),
            open: Price::from_str("100").expect("open"),
            high: Price::from_str("101").expect("high"),
            low: Price::from_str("99").expect("low"),
            close: Price::from_str("100.5").expect("close"),
            volume: Qty::from_str("2").expect("volume"),
            trades: Some(3),
        };
        let response = CandlesResponse {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::S1,
            venue: Some(ProviderId::Hyperliquid),
            candles: vec![candle(0), candle(1)],
        };
        let visible = chart_candles(&response);
        let heading = chart_header_text(
            &response,
            response.candles.len(),
            &visible,
            0,
            ChartScale::ONE,
            120,
        );
        let stamp = super::utc_hhmmss(1_766_000_000_000);
        assert!(
            heading.starts_with(&format!(
                "CHART · BTC/USD · S1 · trades since {stamp} (local) · 2 bars"
            )),
            "unexpected heading: {heading}"
        );
    }

    #[test]
    fn the_watchlist_window_follows_the_selected_row() {
        let mut pane = PaneState {
            id: PaneId::new(1),
            title: crate::state::WATCHLIST_TITLE,
            scroll: 0,
            selected_row: None,
            chart_scale: ChartScale::snap(1),
        };

        // A row already inside the window leaves the offset alone.
        pane.selected_row = Some(3);
        assert_eq!(watch_scroll(763, &pane, 10), 0);

        // The first row past the window moves it by exactly one, so the
        // selection lands on the last drawn line.
        pane.selected_row = Some(10);
        assert_eq!(watch_scroll(763, &pane, 10), 1);

        // A selection above the window snaps the window up onto it.
        pane.scroll = 40;
        pane.selected_row = Some(12);
        assert_eq!(watch_scroll(763, &pane, 10), 12);

        // Without a selection the pane's own offset applies, clamped to the
        // last row so the viewport never scrolls into blank space.
        pane.selected_row = None;
        pane.scroll = 900;
        assert_eq!(watch_scroll(763, &pane, 10), 762);
    }

    #[test]
    fn the_header_note_counts_columns_and_the_span_they_cover() {
        // 1_440 one-minute bars at ×5 is 288 columns of 5 minutes: a day.
        let note = chart_scale_note(1_440, ChartScale::snap(5), Timeframe::M1, 110).unwrap();
        assert_eq!(note, "110 of 288 cols · 9h10m seen");

        // 100 bars at ×15 is 7 columns (partial tail) of 15 minutes: 1h45m.
        let note = chart_scale_note(100, ChartScale::snap(15), Timeframe::M1, 110).unwrap();
        assert_eq!(note, "7 cols · 1h45m seen");

        // 60 one-hour bars at ×2 is 30 columns: 60 hours.
        let note = chart_scale_note(60, ChartScale::snap(2), Timeframe::H1, 110).unwrap();
        assert_eq!(note, "30 cols · 60h seen");
    }

    #[test]
    fn an_unscaled_or_empty_chart_gets_no_note() {
        assert!(chart_scale_note(500, ChartScale::ONE, Timeframe::M1, 110).is_none());
        assert!(chart_scale_note(0, ChartScale::snap(5), Timeframe::M1, 110).is_none());
    }

    #[test]
    fn spans_are_written_the_way_the_header_reads_them() {
        assert_eq!(span_label(45_000), "45s", "sub-minute spans are seconds");
        assert_eq!(span_label(500), "500ms", "finer than a second is ms");
        assert_eq!(span_label(90_000), "1m");
        assert_eq!(span_label(3_600_000), "1h");
        assert_eq!(span_label(3_660_000), "1h1m");
        assert_eq!(span_label(86_400_000 + 3_600_000), "25h");
    }

    #[test]
    fn every_supported_timeframe_has_a_length() {
        assert_eq!(timeframe_millis(Timeframe::M1), 60_000);
        assert_eq!(timeframe_millis(Timeframe::H4), 14_400_000);
        assert_eq!(timeframe_millis(Timeframe::D1), 86_400_000);
    }
}
