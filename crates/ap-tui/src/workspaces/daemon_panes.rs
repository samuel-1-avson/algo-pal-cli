//! What the panes show once a daemon has answered: bots, orders, positions, the
//! account, its limits and the daemon itself.
//!
//! Each function returns `None` while the session has not heard from a daemon, and
//! the workspace then draws its own "not connected" text. When the daemon stopped
//! answering, every pane keeps the last values under a line that says so and when
//! they are from.
//!
//! Amounts stay exact decimals up to the text. A value the daemon did not give is
//! `--` or the reason, never a zero.

use ap_api::{BotView, DaemonSnapshot, FillView, OrderView, Part, RiskStatusResponse};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use rust_decimal::{Decimal, RoundingStrategy};

use crate::daemon::{DaemonLink, is_running};
use crate::state::{AppState, PaneState};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::numfmt::group_thousands;
use crate::widgets::{elide, sanitize, text_width};

/// Shown for a value the daemon did not give.
const UNKNOWN: &str = "--";

/// The values to draw, and why they are not current when they are not.
struct Shown<'a> {
    daemon: &'a DaemonSnapshot,
    lost: Option<String>,
}

fn shown(state: &AppState) -> Option<Shown<'_>> {
    match state.daemon_link() {
        DaemonLink::Absent => None,
        DaemonLink::Live(daemon) => Some(Shown { daemon, lost: None }),
        DaemonLink::Lost { last, why } => Some(Shown {
            daemon: last,
            lost: Some(why),
        }),
    }
}

/// One column of a table: header, width, and whether it holds numbers.
type Column = (&'static str, usize, bool);

/// A table cell and the colour that carries its meaning a second time.
type Cell = (String, ColorRole);

/// A pane under construction.
struct Pane<'a> {
    width: usize,
    theme: &'a ResolvedTheme,
    lines: Vec<Line<'static>>,
}

impl<'a> Pane<'a> {
    fn new(title: &str, shown: &Shown<'_>, width: usize, theme: &'a ResolvedTheme) -> Self {
        let mut pane = Self {
            width,
            theme,
            lines: Vec::new(),
        };
        pane.push(title, theme.bright_style());
        if let Some(why) = &shown.lost {
            // The time comes first: the narrowest pane still shows it.
            let heard = utc(shown.daemon.read_at, "%H:%M:%S");
            pane.say(
                &format!("DAEMON LOST at {heard} UTC. These are its last values."),
                ColorRole::Danger,
            );
            pane.say(why, ColorRole::Danger);
        }
        pane
    }

    fn push(&mut self, text: &str, style: Style) {
        self.lines
            .push(Line::styled(elide(&sanitize(text), self.width), style));
    }

    fn say(&mut self, text: &str, role: ColorRole) {
        self.push(text, self.theme.style(role));
    }

    /// `text` on as many lines as it needs, for what must not be cut off.
    fn paragraph(&mut self, text: &str, role: ColorRole) {
        let mut line = String::new();
        for word in sanitize(text).split_whitespace() {
            if !line.is_empty() && text_width(&line) + 1 + text_width(word) > self.width {
                self.say(&std::mem::take(&mut line), role);
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        self.say(&line, role);
    }

    /// `label` in a fixed column, then `value`.
    fn pair(&mut self, label: &str, value: &str, role: ColorRole) {
        const LABEL: usize = 16;
        self.lines.push(Line::from(vec![
            Span::styled(
                format!("{label:<LABEL$}"),
                self.theme.style(ColorRole::Muted),
            ),
            Span::styled(
                elide(&sanitize(value), self.width.saturating_sub(LABEL)),
                self.theme.style(role),
            ),
        ]));
    }

    /// The header and the rows, skipping the ones scrolled past.
    fn table(&mut self, columns: &[Column], rows: Vec<Vec<Cell>>, scroll: u16) {
        let style = self.theme.surface_alt_style().add_modifier(Modifier::BOLD);
        let names = columns.iter().map(|(name, ..)| (*name, style));
        let mut header = self.cells(columns, names);
        let used = header.width();
        header.push_span(Span::styled(
            " ".repeat(self.width.saturating_sub(used)),
            style,
        ));
        self.lines.push(header);
        let first = usize::from(scroll).min(rows.len().saturating_sub(1));
        for row in rows.into_iter().skip(first) {
            let cells = row
                .iter()
                .map(|(text, role)| (text.as_str(), self.theme.style(*role)));
            let line = self.cells(columns, cells);
            self.lines.push(line);
        }
    }

    /// One row of cells. The column at the pane's edge gets what room is left,
    /// and the ones after it are not drawn.
    fn cells<'c>(
        &self,
        columns: &[Column],
        cells: impl Iterator<Item = (&'c str, Style)>,
    ) -> Line<'static> {
        let mut room = self.width;
        let mut spans = Vec::with_capacity(columns.len());
        for ((text, style), (_, width, right)) in cells.zip(columns) {
            let width = (*width).min(room);
            let mut text = fit(&sanitize(text), width, *right);
            room -= width;
            if room > 0 {
                text.push(' ');
                room -= 1;
            }
            spans.push(Span::styled(text, style));
        }
        Line::from(spans)
    }
}

/// Orders that still work, then the newest finished ones.
pub(super) fn blotter(
    state: &AppState,
    pane: &PaneState,
    width: usize,
    theme: &ResolvedTheme,
) -> Option<Vec<Line<'static>>> {
    const COLUMNS: [Column; 9] = [
        ("TIME", 5, false),
        ("SYMBOL", 8, false),
        ("SIDE", 4, false),
        ("QTY", 8, true),
        ("PRICE", 9, true),
        ("STATUS", 8, false),
        ("REALIZED", 9, true),
        ("BOOK", 14, false),
        ("TYPE", 10, false),
    ];
    let shown = shown(state)?;
    let daemon = shown.daemon;
    let working = daemon.working.as_ref();
    let title = match working {
        Ok(orders) => format!("ORDERS · {} working", orders.len()),
        Err(_) => "ORDERS".to_owned(),
    };
    let mut view = Pane::new(&title, &shown, width, theme);
    if let Some(why) = working.err().or(daemon.recent.as_ref().err()) {
        view.say(&format!("Orders not read: {why}"), ColorRole::Warn);
    }
    let open = working.map_or(&[][..], Vec::as_slice);
    let finished = daemon
        .recent
        .iter()
        .flatten()
        .rev()
        .filter(|order| !open.iter().any(|other| other.order_id == order.order_id));
    let rows: Vec<Vec<Cell>> = open
        .iter()
        .chain(finished)
        .map(|order| order_row(order, daemon))
        .collect();
    if rows.is_empty() {
        if daemon.working.is_ok() && daemon.recent.is_ok() {
            view.say("No orders yet.", ColorRole::Muted);
        }
        return Some(view.lines);
    }
    view.table(&COLUMNS, rows, pane.scroll);
    Some(view.lines)
}

fn order_row(order: &OrderView, daemon: &DaemonSnapshot) -> Vec<Cell> {
    let at = order
        .avg_fill_price
        .or(order.limit_price)
        .or(order.stop_price);
    let status = match order.status.as_str() {
        "PARTIALLY_FILLED" => "PARTIAL",
        other => other,
    };
    let status_role = match status {
        "REJECTED" => ColorRole::Danger,
        "FILLED" | "CANCELED" | "EXPIRED" => ColorRole::Muted,
        _ => ColorRole::Accent,
    };
    let pnl = realized(order, &daemon.fills);
    vec![
        (millis(order.submitted_at, "%H:%M"), ColorRole::Muted),
        (order.symbol.clone(), ColorRole::Fg),
        (order.side.clone(), side_role(&order.side)),
        (order.qty.normalize().to_string(), ColorRole::Fg),
        (at.map_or_else(|| UNKNOWN.to_owned(), price), ColorRole::Fg),
        (status.to_owned(), status_role),
        (
            pnl.map_or_else(|| UNKNOWN.to_owned(), signed),
            pnl.map_or(ColorRole::Muted, pnl_role),
        ),
        (book_name(&order.book, &daemon.bots), ColorRole::Fg),
        (order.kind.clone(), ColorRole::Muted),
    ]
}

/// What an order realized, before fees. `None` when it closed nothing, or when
/// not every one of its fills is at hand.
fn realized(order: &OrderView, fills: &Part<Vec<FillView>>) -> Option<Decimal> {
    let mut filled = Decimal::ZERO;
    let mut total = Decimal::ZERO;
    for fill in fills.iter().flatten() {
        if fill.order_id == order.order_id {
            filled = filled.checked_add(fill.qty)?;
            total = total.checked_add(fill.realized_pnl)?;
        }
    }
    (filled == order.filled_qty && !total.is_zero()).then_some(total)
}

/// The account in one line, then every open position at its mark.
pub(super) fn positions(
    state: &AppState,
    pane: &PaneState,
    width: usize,
    theme: &ResolvedTheme,
) -> Option<Vec<Line<'static>>> {
    const COLUMNS: [Column; 7] = [
        ("SYMBOL", 8, false),
        ("BOOK", 12, false),
        ("QTY", 9, true),
        ("ENTRY", 9, true),
        ("MARK", 9, true),
        ("UPNL", 9, true),
        ("AT", 5, false),
    ];
    let shown = shown(state)?;
    let daemon = shown.daemon;
    let mut view = Pane::new("OPEN POSITIONS", &shown, width, theme);
    match &daemon.risk {
        Ok(risk) => view.say(
            &format!(
                "Equity {}  ·  Cash {}  ·  uPnL {}  ·  Margin {}",
                usd(risk.equity),
                usd(risk.cash),
                signed(risk.unrealized_pnl),
                usd(risk.locked_margin)
            ),
            ColorRole::Fg,
        ),
        Err(why) => view.say(&format!("Equity and cash unknown: {why}"), ColorRole::Warn),
    }
    let rows = match &daemon.positions {
        Err(why) => {
            view.say(&format!("Positions not read: {why}"), ColorRole::Warn);
            return Some(view.lines);
        }
        Ok(positions) if positions.is_empty() => {
            view.say("No open positions.", ColorRole::Muted);
            return Some(view.lines);
        }
        Ok(positions) => positions,
    };
    let rows = rows
        .iter()
        .map(|position| {
            vec![
                (position.symbol.clone(), ColorRole::Fg),
                (book_name(&position.book, &daemon.bots), ColorRole::Fg),
                (
                    position.qty.normalize().to_string(),
                    side_role(&position.side),
                ),
                (price(position.avg_entry), ColorRole::Fg),
                (price(position.mark), ColorRole::Fg),
                (
                    signed(position.unrealized_pnl),
                    pnl_role(position.unrealized_pnl),
                ),
                (
                    position
                        .mark_at
                        .map_or_else(|| UNKNOWN.to_owned(), |at| millis(at, "%H:%M")),
                    ColorRole::Muted,
                ),
            ]
        })
        .collect();
    view.table(&COLUMNS, rows, pane.scroll);
    Some(view.lines)
}

/// Every bot, its state and what it has made.
pub(super) fn bots(
    state: &AppState,
    pane: &PaneState,
    width: usize,
    theme: &ResolvedTheme,
) -> Option<Vec<Line<'static>>> {
    const COLUMNS: [Column; 8] = [
        ("BOT", 12, false),
        ("STATE", 8, false),
        ("SYMBOL", 8, false),
        ("NET PNL", 10, true),
        ("STRATEGY", 20, false),
        ("SIZE", 10, true),
        ("BARS", 6, true),
        ("LAST", 5, false),
    ];
    let shown = shown(state)?;
    let daemon = shown.daemon;
    let bots = match &daemon.bots {
        Ok(bots) => bots,
        Err(why) => {
            let mut view = Pane::new("BOTS", &shown, width, theme);
            view.say(&format!("Bots not read: {why}"), ColorRole::Warn);
            return Some(view.lines);
        }
    };
    let running = bots.iter().filter(|bot| is_running(bot)).count();
    let title = format!("BOTS · {running} of {} running", bots.len());
    let mut view = Pane::new(&title, &shown, width, theme);
    if bots.is_empty() {
        view.say("No bots. CLI: algopal bots create", ColorRole::Muted);
        return Some(view.lines);
    }
    let rows = bots
        .iter()
        .map(|bot| {
            let pnl = net_pnl(bot, &daemon.risk);
            let size = match (&bot.capital_usd, &bot.qty) {
                (Some(capital), _) => capital.parse().map_or_else(|_| capital.clone(), usd_whole),
                (None, Some(qty)) => qty.clone(),
                (None, None) => UNKNOWN.to_owned(),
            };
            vec![
                (bot.name.clone(), ColorRole::Fg),
                (bot.state.clone(), bot_role(&bot.state)),
                (bot.symbol.clone(), ColorRole::Fg),
                (
                    pnl.map_or_else(|| UNKNOWN.to_owned(), signed),
                    pnl.map_or(ColorRole::Muted, pnl_role),
                ),
                (bot.strategy.clone(), ColorRole::Fg),
                (size, ColorRole::Fg),
                (bot.bars_seen.to_string(), ColorRole::Muted),
                (
                    bot.last_bar_at
                        .as_ref()
                        .and_then(|at| at.parse::<Timestamp>().ok())
                        .map_or_else(|| UNKNOWN.to_owned(), |at| utc(at, "%H:%M")),
                    ColorRole::Muted,
                ),
            ]
        })
        .collect();
    view.table(&COLUMNS, rows, pane.scroll);
    // A bot keeps its reason after the halt is cleared.
    for bot in bots.iter().filter(|bot| bot.state == "halted") {
        if let Some(reason) = &bot.halt_reason {
            view.say(&format!("{} halted: {reason}", bot.name), ColorRole::Danger);
        }
    }
    if let Err(why) = &daemon.risk {
        view.say(&format!("Net PnL unknown: {why}"), ColorRole::Warn);
    }
    Some(view.lines)
}

/// What a bot has made after costs. A bot without a book has never traded.
fn net_pnl(bot: &BotView, risk: &Part<RiskStatusResponse>) -> Option<Decimal> {
    let risk = risk.as_ref().ok()?;
    let book = risk
        .books
        .iter()
        .find(|result| bot_id(&result.book) == Some(bot.id.as_str()));
    Some(book.map_or(Decimal::ZERO, |result| result.net_pnl))
}

/// What needs a person, the kill switch, the day so far and the limits in force.
pub(super) fn limits(
    state: &AppState,
    width: usize,
    theme: &ResolvedTheme,
) -> Option<Vec<Line<'static>>> {
    let shown = shown(state)?;
    let daemon = shown.daemon;
    let option = state.daemon().store_option();
    let mut view = Pane::new("RISK · IN FORCE IN THE DAEMON", &shown, width, theme);
    if daemon.health.alerts.is_none() {
        view.pair(
            "Alerts",
            "unknown: this daemon is from an older version",
            ColorRole::Warn,
        );
    }
    for alert in daemon.health.alerts.iter().flatten() {
        let since = millis(alert.since, "%H:%M UTC");
        let role = if alert.critical {
            ColorRole::Danger
        } else {
            ColorRole::Warn
        };
        view.paragraph(
            &format!("ALERT since {since} · {}: {}", alert.title, alert.message),
            role,
        );
    }
    match &daemon.kill_switch {
        Ok(level) if level == "off" => view.pair("Kill Switch", "OFF", ColorRole::Up),
        Ok(level) => view.pair("Kill Switch", &level.to_uppercase(), ColorRole::Danger),
        Err(why) => view.pair("Kill Switch", &format!("unknown: {why}"), ColorRole::Warn),
    }
    view.pair("Live Lock", "ENFORCED (not in this build)", ColorRole::Up);
    match &daemon.risk {
        Ok(risk) => risk_lines(&mut view, risk),
        Err(why) => {
            view.pair("Limits", &format!("unknown: {why}"), ColorRole::Warn);
            view.pair(
                "From a shell",
                &format!("algopal risk show{option}"),
                ColorRole::Fg,
            );
        }
    }
    view.say("", ColorRole::Fg);
    view.say(
        "This app only reads the daemon. From a shell:",
        ColorRole::Muted,
    );
    view.pair(
        "Stop trading",
        &format!("algopal kill halt{option}"),
        ColorRole::Fg,
    );
    view.pair(
        "Close all",
        &format!("algopal kill flatten{option}"),
        ColorRole::Fg,
    );
    Some(view.lines)
}

fn risk_lines(view: &mut Pane<'_>, risk: &RiskStatusResponse) {
    let policy = &risk.policy;
    view.pair("Equity", &usd(risk.equity), ColorRole::Fg);
    match &risk.day {
        Some(day) => {
            view.pair(
                "Today",
                &format!(
                    "{:+.2}% since {} (stops at -{}%)",
                    day.daily_pnl_pct,
                    usd(day.start_of_day_equity),
                    policy.max_daily_loss_pct
                ),
                if day.daily_pnl_pct < 0.0 {
                    ColorRole::Down
                } else {
                    ColorRole::Up
                },
            );
            view.pair(
                "Drawdown",
                &format!(
                    "{:.2}% (stops at {}%)",
                    day.drawdown_pct, policy.max_account_drawdown_pct
                ),
                ColorRole::Fg,
            );
        }
        None => view.pair("Today", "the trading day has not begun", ColorRole::Muted),
    }
    // Switches of the policy itself, beside the kill switch.
    let blocked: Vec<&str> = [
        (policy.freeze_new_positions, "new positions"),
        (policy.reduce_only_mode, "every order that adds risk"),
    ]
    .into_iter()
    .filter_map(|(on, what)| on.then_some(what))
    .collect();
    if !blocked.is_empty() {
        view.pair("Refused", &blocked.join(", "), ColorRole::Danger);
    }
    view.say("", ColorRole::Fg);
    view.say(
        &format!("LIMITS · set in the {}", risk.policy_source),
        ColorRole::Accent,
    );
    for (label, value) in [
        (
            "One order",
            format!("at most {}", usd(policy.max_order_notional_usd)),
        ),
        (
            "One position",
            format!(
                "at most {}% of equity",
                policy.max_position_concentration_pct
            ),
        ),
        (
            "Open positions",
            format!("at most {}", policy.max_open_positions),
        ),
        (
            "Leverage",
            format!(
                "at most {}x gross, {}x net",
                policy.max_gross_leverage, policy.max_net_leverage
            ),
        ),
        ("Spread", format!("at most {} bps", policy.max_spread_bps)),
        (
            "Quote age",
            format!("at most {} s", policy.max_data_age_seconds),
        ),
        (
            "Short sales",
            if policy.allow_shorting {
                "allowed"
            } else {
                "not allowed"
            }
            .to_owned(),
        ),
    ] {
        view.pair(label, &value, ColorRole::Fg);
    }
    if let Some(problem) = &risk.blackout_problem {
        view.pair(
            "News",
            "every order that adds risk is refused",
            ColorRole::Danger,
        );
        view.paragraph(problem, ColorRole::Danger);
    } else if policy.blackout_window_enabled {
        let minutes = policy.blackout_minutes_before_after;
        view.pair(
            "News",
            &format!("no new risk within {minutes} min of a scheduled event"),
            ColorRole::Fg,
        );
    }
}

/// Why there is no connection to the daemon, after an empty line. Empty until the
/// app has looked for one.
pub(super) fn no_connection(
    state: &AppState,
    width: usize,
    theme: &ResolvedTheme,
) -> Vec<Line<'static>> {
    let mut view = Pane {
        width,
        theme,
        lines: Vec::new(),
    };
    if let Some(why) = state.daemon().problem() {
        view.say("", ColorRole::Fg);
        view.paragraph(why, ColorRole::Warn);
    }
    view.lines
}

/// The daemon's own state, for the Health pane. Empty when no ledger is watched.
pub(super) fn health(state: &AppState, width: usize, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let Some(ledger) = state.daemon().ledger() else {
        return Vec::new();
    };
    let mut view = Pane {
        width,
        theme,
        lines: Vec::new(),
    };
    view.push(
        "DAEMON",
        theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD),
    );
    let link = state.daemon_link();
    match &link {
        DaemonLink::Live(_) => view.pair("State", "running", ColorRole::Up),
        DaemonLink::Lost { why, .. } => {
            view.pair("State", "LOST", ColorRole::Danger);
            view.paragraph(why, ColorRole::Danger);
        }
        DaemonLink::Absent => match state.daemon().problem() {
            Some(why) => {
                view.pair("State", "not connected", ColorRole::Warn);
                view.paragraph(why, ColorRole::Warn);
            }
            None => view.pair("State", "not asked yet", ColorRole::Warn),
        },
    }
    if let DaemonLink::Live(daemon) | DaemonLink::Lost { last: daemon, .. } = link {
        let health = &daemon.health;
        let since = health.started_at.map_or_else(String::new, |at| {
            format!(", since {}", millis(at, "%Y-%m-%d %H:%M UTC"))
        });
        view.pair("Process", &format!("{}{since}", health.pid), ColorRole::Fg);
        view.pair(
            "Feed",
            health.feed.as_deref().unwrap_or("none"),
            ColorRole::Fg,
        );
        if let Some(problem) = &health.history {
            view.pair("History", problem, ColorRole::Warn);
        }
        if health.pump_failing {
            let error = health.last_pump_error.as_deref().unwrap_or("no reason");
            view.pair(
                "Trading loop",
                &format!("FAILING: {error}"),
                ColorRole::Danger,
            );
        } else {
            let faults = match health.pump_errors {
                0 => "no faults".to_owned(),
                count => format!("working; faults since it started: {count}"),
            };
            view.pair("Trading loop", &faults, ColorRole::Fg);
        }
    }
    view.pair("Ledger", &ledger.path.display().to_string(), ColorRole::Fg);
    view.say("", ColorRole::Fg);
    view.lines
}

/// Pads or cuts `text` to exactly `width` cells.
fn fit(text: &str, width: usize, right: bool) -> String {
    let text = elide(text, width);
    if right {
        format!("{text:>width$}")
    } else {
        format!("{text:<width$}")
    }
}

/// The ULID of a bot's book, `None` for the manual book.
fn bot_id(book: &str) -> Option<&str> {
    book.strip_prefix("BOT:")
}

/// The bot's name for its book, `manual`, or the end of an id nobody names.
fn book_name(book: &str, bots: &Part<Vec<BotView>>) -> String {
    let Some(id) = bot_id(book) else {
        return book.to_lowercase();
    };
    bots.iter().flatten().find(|bot| bot.id == id).map_or_else(
        || {
            format!(
                "bot …{}",
                id.get(id.len().saturating_sub(6)..).unwrap_or(id)
            )
        },
        |bot| bot.name.clone(),
    )
}

fn side_role(side: &str) -> ColorRole {
    match side {
        "BUY" | "LONG" => ColorRole::Up,
        "SELL" | "SHORT" => ColorRole::Down,
        _ => ColorRole::Fg,
    }
}

fn bot_role(state: &str) -> ColorRole {
    match state {
        "running" => ColorRole::Up,
        "halted" => ColorRole::Danger,
        "paused" => ColorRole::Warn,
        _ => ColorRole::Muted,
    }
}

fn pnl_role(pnl: Decimal) -> ColorRole {
    if pnl.is_zero() {
        ColorRole::Muted
    } else if pnl.is_sign_negative() {
        ColorRole::Down
    } else {
        ColorRole::Up
    }
}

/// Rounds to `places`, an exact half away from zero.
fn rounded(value: Decimal, places: u32) -> Decimal {
    value.round_dp_with_strategy(places, RoundingStrategy::MidpointAwayFromZero)
}

/// A price with the decimals its size needs and no trailing zeros.
fn price(value: Decimal) -> String {
    let size = value.abs();
    let places = if size >= Decimal::from(1_000) {
        2
    } else if size >= Decimal::ONE {
        4
    } else {
        8
    };
    rounded(value, places).normalize().to_string()
}

/// `$99,954.98`.
pub(crate) fn usd(value: Decimal) -> String {
    let text = format!("{:.2}", rounded(value, 2).abs());
    let (whole, cents) = text.split_once('.').unwrap_or((&text, "00"));
    let sign = if rounded(value, 2).is_sign_negative() && !rounded(value, 2).is_zero() {
        "-"
    } else {
        ""
    };
    format!("{sign}${}.{cents}", group_thousands(whole))
}

/// `$5,000` when there are no cents.
fn usd_whole(value: Decimal) -> String {
    let text = usd(value);
    text.strip_suffix(".00").map(str::to_owned).unwrap_or(text)
}

/// `+$1.20`, `-$7.73` or `$0.00`.
fn signed(value: Decimal) -> String {
    let text = usd(value);
    if text.starts_with('-') || rounded(value, 2).is_zero() {
        text
    } else {
        format!("+{text}")
    }
}

fn utc(at: Timestamp, format: &str) -> String {
    at.to_zoned(TimeZone::UTC).strftime(format).to_string()
}

fn millis(at: i64, format: &str) -> String {
    Timestamp::from_millisecond(at).map_or_else(|_| UNKNOWN.to_owned(), |at| utc(at, format))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{price, signed, usd, usd_whole};

    #[test]
    fn amounts_are_rounded_once_from_the_exact_value() {
        for (value, text) in [
            ("99954.98133881", "$99,954.98"),
            ("1234567.005", "$1,234,567.01"),
            ("-45.01866119", "-$45.02"),
            ("-0.004", "$0.00"),
            ("0", "$0.00"),
        ] {
            assert_eq!(usd(value.parse().unwrap()), text, "{value}");
        }
        assert_eq!(usd_whole("5000".parse().unwrap()), "$5,000");
        assert_eq!(usd_whole("5000.5".parse().unwrap()), "$5,000.50");
        assert_eq!(signed("1.2".parse().unwrap()), "+$1.20");
        assert_eq!(signed("-7.7304".parse().unwrap()), "-$7.73");
        assert_eq!(signed("0.001".parse().unwrap()), "$0.00");
    }

    #[test]
    fn a_price_keeps_the_decimals_its_size_needs() {
        for (value, text) in [
            ("47755.00", "47755"),
            ("47755.123", "47755.12"),
            ("61.40305", "61.4031"),
            ("0.00001234", "0.00001234"),
        ] {
            assert_eq!(price(value.parse().unwrap()), text, "{value}");
        }
    }
}
