//! Transient toast notifications.
//!
//! A toast is typed by severity, carries one message, and expires after a
//! number of deterministic ticks. The collection is bounded: pushing past
//! [`MAX_VISIBLE_TOASTS`] drops the oldest entry, so a burst of API errors can
//! never grow state without limit.
//!
//! Ticks are injected with [`crate::action::Action::Tick`]; nothing here reads
//! a wall clock, so expiry is a pure function of the state and reproducible in
//! a test.

// The module is named after its central type.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::theme::{ColorRole, ResolvedTheme, active as active_theme};
use crate::widgets::{elide, sanitize, text_width, wrap_text};

/// Toasts are at most this many rows tall; the oldest is dropped first.
pub const MAX_VISIBLE_TOASTS: usize = 3;

/// Preferred width of the toast stack, in cells.
const TOAST_WIDTH: u16 = 46;

/// Horizontal inset from the right edge.
const TOAST_INSET: u16 = 2;

/// Most rows one toast may use before its remaining words are elided. A
/// 46-column toast carrying a long `--store` command needs about six rows.
const MAX_TOAST_ROWS: usize = 6;

/// How serious a toast is.
///
/// The severity is always spelled out next to its glyph, so the stack stays
/// readable without colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ToastSeverity {
    /// Neutral information.
    Info,
    /// An operation finished successfully.
    Success,
    /// Something is degraded but usable.
    Warning,
    /// An operation failed.
    Error,
}

impl ToastSeverity {
    /// The short word shown in the toast.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Success => "OK",
            Self::Warning => "WARN",
            Self::Error => "ERR",
        }
    }

    /// The leading glyph, a second non-colour signal.
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Info => "ℹ",
            Self::Success => "✓",
            Self::Warning => "⚠",
            Self::Error => "✕",
        }
    }

    /// How many ticks the toast stays on screen.
    #[must_use]
    pub const fn ttl_ticks(self) -> u64 {
        match self {
            Self::Info => 6,
            Self::Success => 5,
            Self::Warning => 8,
            Self::Error => 12,
        }
    }

    /// The colour role paired with [`Self::glyph`] and [`Self::label`].
    const fn role(self) -> ColorRole {
        match self {
            Self::Info => ColorRole::Accent,
            Self::Success => ColorRole::Up,
            Self::Warning => ColorRole::Warn,
            Self::Error => ColorRole::Danger,
        }
    }
}

/// One queued notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    severity: ToastSeverity,
    message: String,
    expires_at: u64,
}

impl Toast {
    /// The severity.
    #[must_use]
    pub const fn severity(&self) -> ToastSeverity {
        self.severity
    }

    /// The message, never empty and never containing a control character.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The tick at which the toast disappears.
    #[must_use]
    pub const fn expires_at(&self) -> u64 {
        self.expires_at
    }

    /// Whether `now` has reached the expiry tick.
    #[must_use]
    pub const fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }
}

/// A bounded, ticking toast queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toasts {
    entries: Vec<Toast>,
    tick: u64,
    max_visible: usize,
}

impl Toasts {
    /// Builds a queue showing at most `max_visible` toasts.
    ///
    /// A cap of zero is raised to one: a queue that renders nothing would
    /// silently swallow every notification.
    #[must_use]
    pub fn new(max_visible: usize) -> Self {
        Self {
            entries: Vec::new(),
            tick: 0,
            max_visible: max_visible.max(1),
        }
    }

    /// Queues a message.
    ///
    /// Blank and control-only messages are ignored. When the queue is full the
    /// oldest toast is dropped to make room, so the newest information always
    /// wins. Returns whether anything was queued.
    pub fn push(&mut self, severity: ToastSeverity, message: &str) -> bool {
        let message = sanitize(message.trim());
        if message.trim().is_empty() {
            return false;
        }
        while self.entries.len() >= self.max_visible {
            self.entries.remove(0);
        }
        self.entries.push(Toast {
            severity,
            message,
            expires_at: self.tick.saturating_add(severity.ttl_ticks()),
        });
        true
    }

    /// Advances the queue by one tick and drops expired toasts.
    ///
    /// Returns how many toasts expired.
    pub fn tick(&mut self) -> usize {
        self.tick = self.tick.saturating_add(1);
        let before = self.entries.len();
        self.entries.retain(|toast| !toast.is_expired(self.tick));
        before - self.entries.len()
    }

    /// Drops the oldest visible toast. Returns whether one was removed.
    pub fn dismiss_oldest(&mut self) -> bool {
        if self.entries.is_empty() {
            false
        } else {
            self.entries.remove(0);
            true
        }
    }

    /// The visible toasts, oldest first.
    #[must_use]
    pub const fn visible(&self) -> &[Toast] {
        self.entries.as_slice()
    }

    /// The current tick.
    #[must_use]
    pub const fn now(&self) -> u64 {
        self.tick
    }

    /// The maximum number of visible toasts.
    #[must_use]
    pub const fn max_visible(&self) -> usize {
        self.max_visible
    }

    /// Whether no toast is queued.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of queued toasts.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }
}

impl Default for Toasts {
    fn default() -> Self {
        Self::new(MAX_VISIBLE_TOASTS)
    }
}

/// Most rows the stack may cover: half the space above the footer, so a long
/// message never hides the workspace behind it. A very short terminal still
/// gets one row when there is room for it; the newest toasts win the cap.
fn max_stack_rows(viewport: Rect, footer: Rect) -> u16 {
    let available = if footer.height > 0 {
        footer.y.saturating_sub(viewport.y)
    } else {
        viewport.height
    };
    if available == 0 {
        0
    } else {
        (available / 2).max(1)
    }
}

/// Toast stack width for `viewport`: 46 cells, inset from both edges.
fn toast_width(viewport: Rect) -> u16 {
    viewport
        .width
        .saturating_sub(TOAST_INSET * 2)
        .min(TOAST_WIDTH)
}

/// The severity bar and word before the message: `▌ ℹ INFO `.
fn prefix_of(toast: &Toast) -> String {
    format!(
        " {} {} ",
        toast.severity().glyph(),
        toast.severity().label()
    )
}

/// Wraps a toast's message to the cells left beside its prefix, capped at
/// `max_rows`; anything past the cap ends in an ellipsis on the last row.
fn wrapped_message(toast: &Toast, available: usize, max_rows: usize) -> Vec<String> {
    let cap = max_rows.max(1);
    let mut lines = wrap_text(toast.message(), available);
    if lines.len() > cap {
        let tail = lines.split_off(cap - 1).join(" ");
        lines.push(elide(&tail, available));
    }
    lines
}

/// One toast laid out inside the stack: its prefix, wrapped body rows, and
/// the body width those rows fit.
struct PlacedToast<'a> {
    toast: &'a Toast,
    prefix: String,
    available: usize,
    body: Vec<String>,
}

impl PlacedToast<'_> {
    /// Rows this toast occupies; an empty body still keeps its severity row.
    fn height(&self) -> usize {
        self.body.len().max(1)
    }
}

/// Places the newest toasts first until each toast's rows no longer fit in
/// [`max_stack_rows`]; older toasts are dropped whole. Returns oldest-first so
/// the stack reads top to bottom.
fn place<'a>(viewport: Rect, footer: Rect, toasts: &'a Toasts) -> Vec<PlacedToast<'a>> {
    let width = toast_width(viewport);
    let cap = usize::from(max_stack_rows(viewport, footer));
    let mut placed: Vec<PlacedToast<'a>> = Vec::new();
    let mut rows = 0usize;
    if width == 0 || cap == 0 {
        return placed;
    }
    for toast in toasts.visible().iter().rev() {
        let remaining = cap.saturating_sub(rows);
        if remaining == 0 {
            break;
        }
        let prefix = prefix_of(toast);
        let available = usize::from(width).saturating_sub(1 + text_width(&prefix));
        // The newest toast always shows, clipped to the remaining budget; an
        // older toast is shown only if its whole body fits.
        let limit = if rows == 0 {
            remaining.min(MAX_TOAST_ROWS)
        } else {
            MAX_TOAST_ROWS
        };
        let body = wrapped_message(toast, available, limit);
        let height = body.len().max(1);
        if rows > 0 && height > remaining {
            break;
        }
        rows += height;
        placed.push(PlacedToast {
            toast,
            prefix,
            available,
            body,
        });
    }
    placed.reverse();
    placed
}

/// The rectangle the toast stack occupies, above the footer and inset from the
/// right edge, tall enough for the wrapped messages up to the stack cap. Empty
/// when there is nothing to show.
#[must_use]
pub fn area(viewport: Rect, footer: Rect, toasts: &Toasts) -> Rect {
    let placed = place(viewport, footer, toasts);
    let rows: usize = placed.iter().map(PlacedToast::height).sum();
    if rows == 0 {
        return Rect::default();
    }
    let width = toast_width(viewport);
    let height = u16::try_from(rows).unwrap_or(u16::MAX);
    let x = viewport
        .right()
        .saturating_sub(width)
        .saturating_sub(TOAST_INSET);
    let bottom = if footer.height > 0 {
        footer.y
    } else {
        viewport.bottom()
    };
    let y = bottom.saturating_sub(height);
    Rect::new(x, y, width, height)
}

/// Draws the stack over `viewport`, above `footer`, using the active theme.
///
/// The stack is painted over whatever is beneath it: the toasts are a
/// notification surface, not a pane.
pub fn render(frame: &mut Frame<'_>, viewport: Rect, footer: Rect, toasts: &Toasts) {
    render_with_theme(frame, viewport, footer, toasts, active_theme());
}

/// Draws the stack over `viewport`, above `footer`, using an explicit [`ResolvedTheme`].
pub fn render_with_theme(
    frame: &mut Frame<'_>,
    viewport: Rect,
    footer: Rect,
    toasts: &Toasts,
    theme: &ResolvedTheme,
) {
    let placed = place(viewport, footer, toasts);
    let area = area(viewport, footer, toasts);
    if placed.is_empty() || area.is_empty() {
        return;
    }
    frame.render_widget(Clear, area);
    let bg_style = theme.surface_alt_style();
    let mut y = area.y;
    for placed_toast in &placed {
        for line in rows_for(placed_toast, theme) {
            let row = Rect::new(area.x, y, area.width, 1);
            frame.render_widget(Paragraph::new(line).style(bg_style), row);
            y = y.saturating_add(1);
        }
    }
}

/// Builds the rows for one toast: the prefix on the first row and the same
/// indent on continuation rows, every row padded to the stack width.
fn rows_for(placed: &PlacedToast<'_>, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let severity = placed.toast.severity();
    let role_style = if severity == ToastSeverity::Info {
        theme.info_style().add_modifier(Modifier::BOLD)
    } else {
        theme.style(severity.role()).add_modifier(Modifier::BOLD)
    };
    let bar = "▌";
    let indent = " ".repeat(1 + text_width(&placed.prefix));
    let first_text = placed.body.first().map_or("", String::as_str);
    let mut lines = vec![Line::from(vec![
        Span::styled(bar, role_style),
        Span::styled(placed.prefix.clone(), role_style),
        Span::styled(first_text.to_owned(), theme.bright_style()),
        Span::styled(
            " ".repeat(placed.available.saturating_sub(text_width(first_text))),
            Style::default(),
        ),
    ])];
    for continuation in placed.body.iter().skip(1) {
        lines.push(Line::from(vec![
            Span::styled(indent.clone(), Style::default()),
            Span::styled(continuation.clone(), theme.bright_style()),
            Span::styled(
                " ".repeat(placed.available.saturating_sub(text_width(continuation))),
                Style::default(),
            ),
        ]));
    }
    lines
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{MAX_VISIBLE_TOASTS, ToastSeverity, Toasts};

    #[test]
    fn a_toast_expires_after_its_severity_ttl() {
        let mut toasts = Toasts::new(MAX_VISIBLE_TOASTS);
        assert!(toasts.push(ToastSeverity::Info, "loaded"));
        assert_eq!(toasts.len(), 1);
        assert_eq!(
            toasts.visible()[0].expires_at(),
            ToastSeverity::Info.ttl_ticks()
        );

        for _ in 1..ToastSeverity::Info.ttl_ticks() {
            assert_eq!(toasts.tick(), 0);
            assert_eq!(toasts.len(), 1);
        }
        assert_eq!(toasts.tick(), 1, "the final tick expires the toast");
        assert!(toasts.is_empty());
    }

    #[test]
    fn the_queue_keeps_the_newest_toasts_and_drops_the_oldest() {
        let mut toasts = Toasts::new(2);
        assert!(toasts.push(ToastSeverity::Info, "one"));
        assert!(toasts.push(ToastSeverity::Info, "two"));
        assert!(toasts.push(ToastSeverity::Info, "three"));

        let messages: Vec<&str> = toasts.visible().iter().map(super::Toast::message).collect();
        assert_eq!(messages, vec!["two", "three"]);
        assert_eq!(toasts.len(), 2);
    }

    #[test]
    fn blank_and_control_only_messages_are_ignored() {
        let mut toasts = Toasts::new(MAX_VISIBLE_TOASTS);
        assert!(!toasts.push(ToastSeverity::Info, "   "));
        assert!(!toasts.push(ToastSeverity::Error, "\n\t"));
        assert!(toasts.is_empty());
    }

    #[test]
    fn dismiss_removes_one_toast_and_reports_whether_anything_changed() {
        let mut toasts = Toasts::default();
        assert!(!toasts.dismiss_oldest());
        assert!(toasts.push(ToastSeverity::Warning, "slow feed"));
        assert!(toasts.dismiss_oldest());
        assert!(!toasts.dismiss_oldest());
    }

    #[test]
    fn a_zero_cap_is_raised_to_one_instead_of_swallowing_notifications() {
        let mut toasts = Toasts::new(0);
        assert!(toasts.push(ToastSeverity::Info, "kept"));
        assert_eq!(toasts.max_visible(), 1);
        assert_eq!(toasts.len(), 1);
    }
}
