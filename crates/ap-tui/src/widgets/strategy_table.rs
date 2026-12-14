//! The Strategies table model: the port of `lib/terminal/strategy-manager.ts`
//! for the 14 built-in strategies.
//!
//! The reference lists live bots. Here the daemon runs them: a row is `ACTIVE`
//! while one of its bots runs a strategy and `PAUSED` when its bots are all held
//! back. Without a daemon every row is `IDLE`. The metrics are real and are never
//! invented. Directional accuracy is computed causally from the loaded
//! candles, and is a percentage only with [`MIN_ACCURACY_SIGNALS`] signals or more;
//! with fewer the table says how many there were. Win rate, trades and net `PnL`
//! come from the last backtest, and only when that backtest ran this strategy. An
//! unknown metric is `None`, shown as `--`.

use std::cmp::Ordering;

use ap_api::BotView;
use ap_backtest::BacktestResult;
use ap_core::types::Candle;
use ap_strategy::{
    IndicatorSnapshot, StrategyCategory, StrategyId, StrategyRegistry, StrategySignal,
    evaluate_strategy_at_bar,
};

use crate::daemon::is_running;
use crate::state::AppState;

/// Most recent bars the accuracy check reads from the loaded window.
pub const ACCURACY_WINDOW: usize = 240;
/// Forward horizon, in bars, that a directional call is scored against.
pub const ACCURACY_HORIZON: usize = 3;
/// Fewest bars the accuracy check needs (the reference's warm-up floor).
pub const MIN_ACCURACY_BARS: usize = 36;

/// Fewest signals that make a rate. With fewer, one lucky signal moves it by more
/// than five points, and a handful of them reads as a perfect strategy.
pub const MIN_ACCURACY_SIGNALS: u32 = 20;

/// How many of a strategy's directional signals came true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accuracy {
    /// Signals after which the close moved the way they said.
    pub hits: u32,
    /// Signals that could be scored.
    pub signals: u32,
}

impl Accuracy {
    /// The hit rate in percent, or `None` when there are fewer than
    /// [`MIN_ACCURACY_SIGNALS`] to take it from.
    #[must_use]
    pub fn pct(self) -> Option<f64> {
        (self.signals >= MIN_ACCURACY_SIGNALS)
            .then(|| f64::from(self.hits) * 100.0 / f64::from(self.signals))
    }
}

/// Whether a bot of the connected daemon trades a strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStatus {
    /// No bot is known to run this strategy.
    Idle,
    /// A bot is running this strategy.
    Active,
    /// Bots for this strategy exist, and all of them are paused or halted.
    Paused,
}

impl LiveStatus {
    /// The status word shown in the table.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
        }
    }

    /// Sort rank: running first, then paused, then idle.
    const fn rank(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::Paused => 1,
            Self::Idle => 2,
        }
    }
}

/// Which rows the table shows (`ALL`, `ACTIVE`, `PAUSED`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StrategyFilter {
    /// Every built-in strategy.
    #[default]
    All,
    /// Strategies with a running bot.
    Active,
    /// Strategies with a paused bot.
    Paused,
}

impl StrategyFilter {
    /// The filter label shown in the header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
        }
    }

    /// The next filter in the cycle.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Active,
            Self::Active => Self::Paused,
            Self::Paused => Self::All,
        }
    }

    fn keeps(self, row: &StrategyRow) -> bool {
        match self {
            Self::All => true,
            Self::Active => row.status == LiveStatus::Active,
            Self::Paused => row.status == LiveStatus::Paused,
        }
    }
}

/// The table's sort key. Metric sorts put unknown values last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StrategySort {
    /// Running, then paused, then idle; ties by win rate.
    #[default]
    Status,
    /// Directional accuracy, highest first.
    Accuracy,
    /// Win rate, highest first.
    WinRate,
    /// Net `PnL`, highest first.
    Pnl,
    /// Name, A to Z.
    Name,
}

impl StrategySort {
    /// The sort label shown in the header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Status => "STATUS",
            Self::Accuracy => "ACCURACY",
            Self::WinRate => "WIN RATE",
            Self::Pnl => "PNL",
            Self::Name => "NAME",
        }
    }

    /// The next sort key in the cycle.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Status => Self::Accuracy,
            Self::Accuracy => Self::WinRate,
            Self::WinRate => Self::Pnl,
            Self::Pnl => Self::Name,
            Self::Name => Self::Status,
        }
    }
}

/// The table's view settings. They live in [`crate::state::DataState`], so the
/// Enter key and the renderer read the same order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrategyView {
    /// Which rows are shown.
    pub filter: StrategyFilter,
    /// How the shown rows are ordered.
    pub sort: StrategySort,
    /// Whether the accuracy and win-rate cells draw an ASCII bar.
    pub bars: bool,
}

impl Default for StrategyView {
    fn default() -> Self {
        Self {
            filter: StrategyFilter::All,
            sort: StrategySort::Status,
            bars: true,
        }
    }
}

/// One Strategies table row: a built-in strategy and its metrics.
#[derive(Debug, Clone)]
pub struct StrategyRow {
    /// The strategy this row describes; Enter opens it in the Strategy Lab.
    pub id: StrategyId,
    /// The registry name.
    pub name: &'static str,
    /// The registry category.
    pub category: StrategyCategory,
    /// Number of tunable parameters.
    pub params: usize,
    /// What the connected daemon's bots do with it; `Idle` without a daemon.
    pub status: LiveStatus,
    /// Directional accuracy over the loaded window; `None` before one is loaded.
    pub accuracy: Option<Accuracy>,
    /// Win rate of the last backtest that ran this strategy, in percent.
    pub win_rate_pct: Option<f64>,
    /// Closed trades in that backtest.
    pub trades: Option<usize>,
    /// Net `PnL` of that backtest, in account currency.
    pub net_pnl: Option<f64>,
}

/// The closing price of a candle as a float; NaN if the decimal does not parse.
fn close_value(candle: &Candle) -> f64 {
    candle
        .close
        .amount()
        .to_string()
        .parse::<f64>()
        .unwrap_or(f64::NAN)
}

/// Directional accuracy of every built-in strategy over the loaded candles.
///
/// The check reads the last [`ACCURACY_WINDOW`] bars and builds one indicator
/// snapshot for them. The result is aligned with [`StrategyRegistry::definitions`].
/// Fewer than [`MIN_ACCURACY_BARS`] bars gives `None` for every strategy.
#[must_use]
pub fn accuracy_table(candles: &[Candle]) -> Vec<Option<Accuracy>> {
    let definitions = StrategyRegistry::definitions();
    let window = &candles[candles.len().saturating_sub(ACCURACY_WINDOW)..];
    if window.len() < MIN_ACCURACY_BARS {
        return vec![None; definitions.len()];
    }
    let snapshot = IndicatorSnapshot::from_candles(window);
    definitions
        .iter()
        .map(|definition| directional_accuracy(definition.id, window, &snapshot))
        .collect()
}

/// The reference's causal directional check for one strategy.
///
/// A signal at bar `i` only reads candles `0..=i`. It is scored against the
/// close `ACCURACY_HORIZON` bars later: `BUY` hits when the close rose and
/// `SELL` hits when it fell. Bars from the warm-up floor (a quarter of the
/// window, capped at 35) through the last scorable bar are checked. Returns
/// `None` when the window is too short to check anything.
#[must_use]
pub fn directional_accuracy(
    id: StrategyId,
    window: &[Candle],
    snapshot: &IndicatorSnapshot,
) -> Option<Accuracy> {
    let bars = window.len();
    if bars < MIN_ACCURACY_BARS {
        return None;
    }
    let first = (bars / 4).min(35);
    let last = bars - 1 - ACCURACY_HORIZON;
    let mut hits = 0_u32;
    let mut signals = 0_u32;
    for index in first..=last {
        let signal = evaluate_strategy_at_bar(id, window, snapshot, index);
        if signal == StrategySignal::Hold {
            continue;
        }
        let entry = close_value(&window[index]);
        let future = close_value(&window[index + ACCURACY_HORIZON]);
        if !entry.is_finite() || !future.is_finite() || entry <= 0.0 {
            continue;
        }
        signals += 1;
        let hit = match signal {
            StrategySignal::Buy => future > entry,
            StrategySignal::Sell => future < entry,
            _ => false,
        };
        if hit {
            hits += 1;
        }
    }
    Some(Accuracy { hits, signals })
}

/// One row per built-in strategy, in registry order.
///
/// `accuracy` is aligned with the registry (see [`accuracy_table`]). A missing
/// entry reads as unknown. The backtest fills win rate, trades and `PnL` only for
/// the strategy it ran.
#[must_use]
pub fn build_rows(
    accuracy: &[Option<Accuracy>],
    backtest: Option<&BacktestResult>,
) -> Vec<StrategyRow> {
    StrategyRegistry::definitions()
        .iter()
        .enumerate()
        .map(|(index, definition)| {
            let ran = backtest.filter(|result| result.strategy_id == definition.id);
            StrategyRow {
                id: definition.id,
                name: definition.name,
                category: definition.category,
                params: definition.params.len(),
                status: LiveStatus::Idle,
                accuracy: accuracy.get(index).copied().flatten(),
                win_rate_pct: ran
                    .filter(|result| result.metrics.total_trades > 0)
                    .map(|result| result.metrics.win_rate_pct),
                trades: ran.map(|result| result.metrics.total_trades),
                net_pnl: ran.map(|result| result.metrics.net_pnl),
            }
        })
        .collect()
}

/// Descending order with unknown values last.
fn desc_opt(a: Option<f64>, b: Option<f64>) -> Ordering {
    b.unwrap_or(f64::NEG_INFINITY)
        .total_cmp(&a.unwrap_or(f64::NEG_INFINITY))
}

fn compare(a: &StrategyRow, b: &StrategyRow, sort: StrategySort) -> Ordering {
    match sort {
        StrategySort::Status => a
            .status
            .rank()
            .cmp(&b.status.rank())
            .then_with(|| desc_opt(a.win_rate_pct, b.win_rate_pct)),
        StrategySort::Accuracy => desc_opt(
            a.accuracy.and_then(Accuracy::pct),
            b.accuracy.and_then(Accuracy::pct),
        ),
        StrategySort::WinRate => desc_opt(a.win_rate_pct, b.win_rate_pct),
        StrategySort::Pnl => desc_opt(a.net_pnl, b.net_pnl),
        StrategySort::Name => a.name.cmp(b.name),
    }
}

/// The rows `view` shows, filtered and then ordered. The sort is stable, so
/// equal rows keep registry order.
#[must_use]
pub fn filter_and_sort(rows: &[StrategyRow], view: StrategyView) -> Vec<StrategyRow> {
    let mut shown: Vec<StrategyRow> = rows
        .iter()
        .filter(|row| view.filter.keeps(row))
        .cloned()
        .collect();
    shown.sort_by(|a, b| compare(a, b, view.sort));
    shown
}

/// The rows the Strategies pane shows for `state`, in display order. Enter
/// resolves the selected row through this same list.
#[must_use]
pub fn view_rows(state: &AppState) -> Vec<StrategyRow> {
    let data = state.data();
    let mut rows = build_rows(&data.strategy_accuracy, data.backtest.as_ref());
    if let Some(Ok(bots)) = state.daemon_link().live().map(|daemon| &daemon.bots) {
        for row in &mut rows {
            row.status = live_status(row.id, bots);
        }
    }
    filter_and_sort(&rows, state.strategy_view())
}

/// What `bots` do with strategy `id`. One running bot is enough to be active.
fn live_status(id: StrategyId, bots: &[BotView]) -> LiveStatus {
    let mut status = LiveStatus::Idle;
    for bot in bots.iter().filter(|bot| bot.strategy == id.as_str()) {
        if is_running(bot) {
            return LiveStatus::Active;
        }
        if matches!(bot.state.as_str(), "paused" | "halted") {
            status = LiveStatus::Paused;
        }
    }
    status
}

/// A percentage bar in the reference's glyphs: `[===--.....]` in Unicode mode,
/// or `[###:.....]` in strict 7-bit mode. `None` draws an empty bar.
#[must_use]
pub fn pct_bar(pct: Option<f64>, width: usize, strict_ascii: bool) -> String {
    let (full, half) = if strict_ascii { ('#', ':') } else { ('=', '-') };
    let Some(value) = pct.filter(|value| value.is_finite()) else {
        return format!("[{}]", ".".repeat(width));
    };
    let scaled = value.clamp(0.0, 100.0) / 100.0 * cell_count(width);
    let whole = scaled.floor();
    let remainder = scaled - whole;
    let full_cells = cell_index(whole);
    let mut bar = String::with_capacity(width + 2);
    bar.push('[');
    for index in 0..width {
        if index < full_cells {
            bar.push(full);
        } else if index == full_cells && remainder >= 0.35 {
            bar.push(half);
        } else {
            bar.push('.');
        }
    }
    bar.push(']');
    bar
}

/// A bar width as a float. Bar widths are a few cells, so the conversion is exact.
fn cell_count(width: usize) -> f64 {
    f64::from(u32::try_from(width).unwrap_or(u32::MAX))
}

/// The whole number of filled cells in `whole`, which is in `0..=width`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn cell_index(whole: f64) -> usize {
    if whole <= 0.0 { 0 } else { whole as usize }
}

/// A percentage cell, six characters wide: ` 72.5%`, or `    --` when unknown.
#[must_use]
pub fn format_pct(pct: Option<f64>) -> String {
    match pct.filter(|value| value.is_finite()) {
        Some(value) => format!("{value:5.1}%"),
        None => "    --".to_owned(),
    }
}

/// A signed `PnL` cell, such as `+$1234.50`, or `--` when unknown.
#[must_use]
pub fn format_pnl(pnl: Option<f64>) -> String {
    match pnl.filter(|value| value.is_finite()) {
        Some(value) => format!(
            "{}${:.2}",
            if value >= 0.0 { '+' } else { '-' },
            value.abs()
        ),
        None => "--".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{
        Accuracy, LiveStatus, StrategyFilter, StrategyRow, StrategySort, StrategyView, build_rows,
        filter_and_sort, format_pct, format_pnl, pct_bar,
    };
    use ap_strategy::{StrategyId, StrategyRegistry};

    fn row(id: StrategyId, name: &'static str) -> StrategyRow {
        StrategyRow {
            id,
            name,
            category: StrategyRegistry::definitions()[0].category,
            params: 0,
            status: LiveStatus::Idle,
            accuracy: None,
            win_rate_pct: None,
            trades: None,
            net_pnl: None,
        }
    }

    #[test]
    fn percentage_bars_match_the_reference_glyphs() {
        assert_eq!(pct_bar(Some(100.0), 5, true), "[#####]");
        assert_eq!(pct_bar(Some(0.0), 5, true), "[.....]");
        assert_eq!(pct_bar(None, 5, true), "[.....]");
        assert_eq!(pct_bar(Some(50.0), 4, false), "[==..]");
        // 40% of five cells is exactly two cells, with no remainder for a half cell.
        assert_eq!(pct_bar(Some(40.0), 5, true), "[##...]");
        // 70% is 3.5 cells: the half cell appears because the remainder reaches 0.35.
        assert_eq!(pct_bar(Some(70.0), 5, true), "[###:.]");
        assert_eq!(
            pct_bar(Some(250.0), 5, false),
            "[=====]",
            "clamped above 100"
        );
    }

    #[test]
    fn bar_output_is_seven_bit_in_strict_mode() {
        for pct in [0.0, 12.3, 49.9, 77.0, 100.0] {
            let bar = pct_bar(Some(pct), 5, true);
            assert!(bar.is_ascii(), "non-ASCII bar: {bar}");
        }
    }

    #[test]
    fn unknown_metrics_read_as_dashes() {
        assert_eq!(format_pct(None), "    --");
        assert_eq!(format_pct(Some(72.5)), " 72.5%");
        assert_eq!(format_pct(Some(100.0)), "100.0%");
        assert_eq!(format_pnl(None), "--");
        assert_eq!(format_pnl(Some(1234.5)), "+$1234.50");
        assert_eq!(format_pnl(Some(-3.0)), "-$3.00");
    }

    #[test]
    fn accuracy_is_none_below_the_warmup_floor() {
        let accuracy = super::accuracy_table(&[]);
        assert_eq!(accuracy.len(), StrategyRegistry::definitions().len());
        assert!(accuracy.iter().all(Option::is_none));
    }

    #[test]
    fn build_rows_follows_the_registry_and_fills_metrics_only_from_the_run_strategy() {
        let measured = Accuracy {
            hits: 30,
            signals: 50,
        };
        let accuracy = vec![Some(measured); StrategyRegistry::definitions().len()];
        let rows = build_rows(&accuracy, None);
        assert_eq!(rows.len(), StrategyRegistry::definitions().len());
        assert_eq!(rows[0].id, StrategyRegistry::definitions()[0].id);
        assert!(rows.iter().all(|row| row.status == LiveStatus::Idle));
        assert!(rows.iter().all(|row| row.win_rate_pct.is_none()));
        assert!(rows.iter().all(|row| row.accuracy == Some(measured)));
    }

    #[test]
    fn filters_show_no_rows_until_a_bot_runs() {
        let rows = vec![
            row(StrategyId::EmaCrossover, "EMA"),
            row(StrategyId::RsiMeanReversion, "RSI"),
        ];
        let all = filter_and_sort(&rows, StrategyView::default());
        assert_eq!(all.len(), 2);
        for filter in [StrategyFilter::Active, StrategyFilter::Paused] {
            let shown = filter_and_sort(
                &rows,
                StrategyView {
                    filter,
                    ..StrategyView::default()
                },
            );
            assert!(shown.is_empty(), "{filter:?} has no bots in this build");
        }
    }

    #[test]
    fn a_handful_of_lucky_signals_is_not_a_rate_and_does_not_lead_the_table() {
        let of = |hits, signals| Accuracy { hits, signals };
        assert_eq!(of(0, 0).pct(), None);
        assert_eq!(of(9, 9).pct(), None);
        assert_eq!(of(19, 19).pct(), None);
        assert_eq!(of(11, 20).pct(), Some(55.0));

        let mut lucky = row(StrategyId::MacdMomentum, "lucky");
        lucky.accuracy = Some(of(9, 9));
        let mut steady = row(StrategyId::EmaCrossover, "steady");
        steady.accuracy = Some(of(52, 100));
        let shown = filter_and_sort(
            &[lucky, steady],
            StrategyView {
                sort: StrategySort::Accuracy,
                ..StrategyView::default()
            },
        );
        assert_eq!(shown[0].name, "steady");
    }

    #[test]
    fn metric_sorts_put_unknown_values_last() {
        let mut high = row(StrategyId::EmaCrossover, "high");
        high.win_rate_pct = Some(80.0);
        let mut low = row(StrategyId::RsiMeanReversion, "low");
        low.win_rate_pct = Some(40.0);
        let unknown = row(StrategyId::MacdMomentum, "unknown");
        let rows = vec![unknown, low, high];
        let by_win = filter_and_sort(
            &rows,
            StrategyView {
                sort: StrategySort::WinRate,
                ..StrategyView::default()
            },
        );
        let names: Vec<&str> = by_win.iter().map(|row| row.name).collect();
        assert_eq!(names, ["high", "low", "unknown"]);
    }

    #[test]
    fn name_sort_is_alphabetical_and_the_cycles_wrap() {
        let rows = vec![
            row(StrategyId::EmaCrossover, "Charlie"),
            row(StrategyId::RsiMeanReversion, "Alpha"),
        ];
        let by_name = filter_and_sort(
            &rows,
            StrategyView {
                sort: StrategySort::Name,
                ..StrategyView::default()
            },
        );
        assert_eq!(by_name[0].name, "Alpha");
        assert_eq!(StrategySort::Name.next(), StrategySort::Status);
        assert_eq!(StrategyFilter::Paused.next(), StrategyFilter::All);
    }
}
