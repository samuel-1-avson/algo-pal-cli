//! Offline tearsheet tests: every user-supplied label is HTML-escaped, the
//! document carries no external resource, stays under the artifact budget, and
//! always includes each required research section.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::too_many_lines
)]

use ap_backtest::tearsheet::MAX_CURVE_POINTS;
use ap_backtest::{
    BacktestRequest, BacktestResult, BacktestTrade, EquityPoint, ExitReason, MAX_TEARSHEET_BYTES,
    RealityCheckSection, TearsheetInput, TradeSide, render_html, run_historical_backtest,
    suggested_file_name,
};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_strategy::StrategyId;
use ap_testkit::DatasetFixtures;
use jiff::Timestamp;

const FROZEN_NOW: i64 = 1_767_225_600_000;

fn frozen_result() -> (ap_backtest::BacktestResult, Vec<ap_core::types::Candle>) {
    let loaded = DatasetFixtures::new()
        .load("btc_1h")
        .expect("frozen dataset loads");
    let request = BacktestRequest {
        symbol: loaded.symbol.clone(),
        timeframe: Timeframe::H1,
        strategy_id: StrategyId::EmaCrossover,
        initial_capital: 100_000.0,
        fee_bps: 4.0,
        slippage_bps: 3.0,
        risk_per_trade_pct: 1.0,
        stop_loss_atr_mult: 2.0,
    };
    let generated_at = Timestamp::from_millisecond(FROZEN_NOW).expect("valid frozen instant");
    let result = run_historical_backtest(
        &request,
        &loaded.candles,
        ProviderId::Hyperliquid,
        generated_at,
    )
    .expect("frozen backtest runs");
    (result, loaded.candles)
}

#[test]
fn tearsheet_is_self_contained_bounded_and_escapes_labels() {
    let (mut result, candles) = frozen_result();
    result.strategy_name = "Bad </title><script>alert('x')</script> & <b>\"quoted\"</b>".to_owned();
    result.symbol = "<img src=x onerror=alert(1)>".to_owned();
    if let Some(trade) = result.trades.first_mut() {
        trade.id = "T<script>1</script>".to_owned();
    }
    let reason = "<script>evil()</script> & <img src=x onerror=alert(2)>";
    let html = render_html(&TearsheetInput {
        result: &result,
        candles: &candles,
        reality_check: RealityCheckSection::Unavailable { reason },
        coverage: Some("90 of <120> bars"),
    });

    // No active markup survives from any label or note.
    assert!(!html.contains("<script>alert"), "strategy script leaked");
    assert!(!html.contains("<script>evil"), "reality-check note leaked");
    assert!(!html.contains("<img src=x"), "symbol or note tag leaked");
    assert!(!html.contains("<b>\"quoted\""));
    assert!(html.contains(
        "Bad &lt;/title&gt;&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt; &amp; &lt;b&gt;&quot;quoted&quot;&lt;/b&gt;"
    ));
    assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(
        html.contains(
            "&lt;script&gt;evil()&lt;/script&gt; &amp; &lt;img src=x onerror=alert(2)&gt;"
        )
    );
    assert!(html.contains("T&lt;script&gt;1&lt;/script&gt;"));
    assert!(html.contains("<p class=\"sub\">90 of &lt;120&gt; bars</p>"));

    // Strictly offline: no scripts, links, frames, images, or absolute URLs.
    assert!(!html.contains("<script"), "document contains a script tag");
    assert!(!html.contains("<link"), "document contains a link tag");
    assert!(!html.contains("<iframe"), "document contains an iframe");
    assert!(!html.contains("<img"), "document contains an image tag");
    assert!(!html.contains("http://"), "document references http://");
    assert!(!html.contains("https://"), "document references https://");
    assert!(!html.contains("url("), "document uses a CSS url()");
    assert!(!html.contains("@import"), "document imports CSS");

    // Size budget and required sections.
    assert!(
        html.len() < MAX_TEARSHEET_BYTES,
        "tearsheet exceeded 500 KB"
    );
    for section in [
        "id=\"summary\"",
        "id=\"equity-curve\"",
        "id=\"drawdown\"",
        "id=\"monthly-returns\"",
        "id=\"mae-mfe\"",
        "id=\"trades\"",
        "id=\"reality-check\"",
    ] {
        assert!(html.contains(section), "missing section {section}");
    }
    assert!(
        html.contains("NOT RUN"),
        "unavailable reality check is not labelled"
    );
    assert!(html.contains("Research only") || html.contains("research only"));
}

#[test]
fn tearsheet_handles_an_empty_candle_slice_and_renders_monthly_and_scatter_marks() {
    let (result, candles) = frozen_result();
    let html = render_html(&TearsheetInput {
        result: &result,
        candles: &[],
        reality_check: RealityCheckSection::Unavailable {
            reason: "no candles for excursion analysis",
        },
        coverage: None,
    });
    assert!(html.contains("no candles supplied"));
    // Without candles no excursion was measured, so the section stays, says
    // so, and marks no trade.
    assert!(html.contains("id=\"mae-mfe\""));
    assert!(html.contains("UNAVAILABLE"));
    assert!(!html.contains("<circle"));

    let full = render_html(&TearsheetInput {
        result: &result,
        candles: &candles,
        reality_check: RealityCheckSection::Unavailable { reason: "test" },
        coverage: None,
    });
    assert!(
        full.contains("class=\"heat-up-")
            || full.contains("class=\"heat-down-")
            || full.contains("class=\"heat-flat\""),
        "monthly heatmap has no marked cells"
    );
    assert!(full.contains("<svg"), "missing inline SVG chart");
    assert!(!result.trades.is_empty());
}

#[test]
fn suggested_file_name_is_a_flat_safe_html_name() {
    let (mut result, _) = frozen_result();
    let name = suggested_file_name(&result);
    assert!(
        name.starts_with("tearsheet-btc-usd-1h-ema-crossover-bt-"),
        "unexpected name: {name}"
    );
    assert!(
        std::path::Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    );

    result.symbol = "../../etc/<script>".to_owned();
    result.id = "BT/../../evil".to_owned();
    let hostile = suggested_file_name(&result);
    assert!(hostile.starts_with("tearsheet-"));
    assert!(
        std::path::Path::new(&hostile)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    );
    assert!(
        !hostile.contains('/'),
        "file name contains a directory separator"
    );
    assert!(
        !hostile.contains('\\'),
        "file name contains a Windows separator"
    );
    assert!(!hostile.contains(".."), "file name climbs directories");
    assert!(!hostile.contains('<') && !hostile.contains('>'));
}

// ---------------------------------------------------------------------------
// Drawdown accuracy (audit F01)
//
// These tests read the chart the way a person does: a drawn height is turned
// back into a percentage with the chart's own axis labels, and compared with
// losses worked out here from raw equity. They share no scale, constant or
// sign convention with the renderer.
// ---------------------------------------------------------------------------

const HOUR_MS: i64 = 3_600_000;

/// Axis labels carry one decimal and coordinates a tenth of a pixel.
const READING_ERROR_PCT: f64 = 0.1;

/// Open time of the hourly bar at `index`.
fn bar_time(index: usize) -> Timestamp {
    let offset = i64::try_from(index).expect("small index") * HOUR_MS;
    Timestamp::from_millisecond(FROZEN_NOW + offset).expect("valid bar time")
}

/// A caption's spelling of an instant.
fn utc(time: Timestamp) -> String {
    time.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

/// Loss from the running peak at every bar, as the simulator records it: a
/// percentage that is zero at a peak and positive below it.
fn losses(equity: &[f64]) -> Vec<f64> {
    let mut peak = f64::MIN;
    equity
        .iter()
        .map(|&value| {
            peak = peak.max(value);
            (peak - value) / peak * 100.0
        })
        .collect()
}

/// A result whose curve is `equity`, one point an hour.
fn result_with_equity(equity: &[f64]) -> BacktestResult {
    let (mut result, _) = frozen_result();
    let losses = losses(equity);
    result.equity_curve = equity
        .iter()
        .zip(&losses)
        .enumerate()
        .map(|(index, (&equity, &drawdown_pct))| EquityPoint {
            time: bar_time(index),
            equity,
            drawdown_pct,
            benchmark: 100.0,
        })
        .collect();
    result.metrics.max_drawdown_pct = losses.iter().copied().fold(0.0, f64::max);
    result.candle_count = equity.len();
    result.initial_capital = 100.0;
    result.start_time = bar_time(0);
    result.end_time = bar_time(equity.len().saturating_sub(1));
    result.trades.clear();
    result
}

fn render(result: &BacktestResult) -> String {
    render_html(&TearsheetInput {
        result,
        candles: &[],
        reality_check: RealityCheckSection::Unavailable { reason: "test" },
        coverage: None,
    })
}

/// The text between `start` and the next `end`.
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text
        .find(start)
        .unwrap_or_else(|| panic!("missing {start}"))
        + start.len();
    let rest = &text[from..];
    let to = rest
        .find(end)
        .unwrap_or_else(|| panic!("no {end} after {start}"));
    &rest[..to]
}

/// A chart read back from the document.
struct Chart {
    /// Drawn points: horizontal pixel, and the value the axis gives its height.
    points: Vec<(f64, f64)>,
    /// The whole section the chart is in, caption included.
    section: String,
}

impl Chart {
    /// Reads the line of class `line` in the section `id`, whose axis labels
    /// are numbers wrapped in `prefix` and `suffix`.
    fn read(html: &str, id: &str, line: &str, prefix: &str, suffix: &str) -> Self {
        let section = between(html, &format!("<section id=\"{id}\""), "</section>");
        let ticks: Vec<(f64, f64)> = between(section, "<g class=\"grid\">", "</g>")
            .split("<line ")
            .skip(1)
            .map(|tick| {
                let label = between(tick, "class=\"axis\">", "</text>");
                let label = label.strip_prefix(prefix).expect("axis label prefix");
                let label = label.strip_suffix(suffix).expect("axis label suffix");
                (
                    between(tick, "y1=\"", "\"").parse().expect("tick height"),
                    label.parse().expect("tick value"),
                )
            })
            .collect();
        let (first, last) = (ticks[0], ticks[ticks.len() - 1]);
        let per_pixel = (last.1 - first.1) / (last.0 - first.0);
        let points = between(section, &format!("<path class=\"{line}\" d=\""), "\"")
            .split_whitespace()
            .map(|step| {
                let (x, y) = step
                    .trim_start_matches(['M', 'L'])
                    .split_once(',')
                    .expect("a coordinate pair");
                let y: f64 = y.parse().expect("vertical coordinate");
                (
                    x.parse().expect("horizontal coordinate"),
                    first.1 + (y - first.0) * per_pixel,
                )
            })
            .collect();
        Self {
            points,
            section: section.to_owned(),
        }
    }

    fn drawdown(html: &str) -> Self {
        Self::read(html, "drawdown", "dd-line", "", "%")
    }

    fn equity(html: &str) -> Self {
        Self::read(html, "equity-curve", "equity", "$", "")
    }

    /// The lowest drawn point.
    fn lowest(&self) -> (f64, f64) {
        self.points
            .iter()
            .copied()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("a drawn point")
    }

    #[track_caller]
    fn assert_values(&self, expected: &[f64]) {
        let drawn: Vec<f64> = self.points.iter().map(|point| point.1).collect();
        assert_eq!(drawn.len(), expected.len(), "drawn values: {drawn:?}");
        for (drawn_value, expected_value) in drawn.iter().zip(expected) {
            assert!(
                (drawn_value - expected_value).abs() <= READING_ERROR_PCT,
                "drawn {drawn:?}, expected {expected:?}"
            );
        }
    }

    #[track_caller]
    fn assert_says(&self, expected: &str) {
        let caption = between(&self.section, "<p class=\"fine\">", "</p>");
        assert!(
            caption.contains(expected),
            "caption {caption:?} does not say {expected:?}"
        );
    }
}

#[test]
fn drawdown_chart_plots_the_loss_and_names_its_time() {
    let html = render(&result_with_equity(&[100.0, 80.0, 100.0]));
    let chart = Chart::drawdown(&html);

    chart.assert_values(&[0.0, -20.0, 0.0]);
    let (left, middle, right) = (chart.points[0].0, chart.points[1].0, chart.points[2].0);
    assert!(
        (f64::midpoint(left, right) - middle).abs() <= 0.1,
        "the trough belongs to the middle bar, drawn at {middle} between {left} and {right}"
    );
    chart.assert_says("Max drawdown 20.00%");
    chart.assert_says("worst point 2026-01-01 01:00 UTC");
}

#[test]
fn a_one_bar_trough_survives_downsampling_wherever_it_falls() {
    const BARS: usize = 3_000;
    // Every third bar or so is drawn. These fall between two drawn bars, next
    // to either end, and in the middle, where thinning back to the cap used to
    // take a point out again.
    for trough in [1, 1_000, 1_499, 1_500, 2_000, 2_998] {
        let mut equity = vec![100.0; BARS];
        equity[trough] = 80.0;
        let html = render(&result_with_equity(&equity));

        for (name, chart, lowest) in [
            ("drawdown", Chart::drawdown(&html), -20.0),
            ("equity", Chart::equity(&html), 80.0),
        ] {
            assert!(
                chart.points.len() <= MAX_CURVE_POINTS,
                "{name}: {} points",
                chart.points.len()
            );
            assert!(
                (chart.lowest().1 - lowest).abs() <= 1.0,
                "{name}: the trough at bar {trough} is not drawn; lowest value {}",
                chart.lowest().1
            );
        }
        Chart::drawdown(&html).assert_says(&format!("worst point {}", utc(bar_time(trough))));
        let equity = Chart::equity(&html);
        let drawn = format!("curve sampled to {} points", equity.points.len());
        assert!(
            equity.section.contains(&drawn),
            "the legend does not say {drawn:?}"
        );
    }
}

#[test]
fn equal_troughs_are_both_drawn_and_the_first_is_named() {
    let html = render(&result_with_equity(&[100.0, 80.0, 100.0, 80.0, 100.0]));
    let chart = Chart::drawdown(&html);
    chart.assert_values(&[0.0, -20.0, 0.0, -20.0, 0.0]);
    chart.assert_says("worst point 2026-01-01 01:00 UTC");
}

#[test]
fn a_series_that_never_loses_is_flat_and_names_no_worst_point() {
    for equity in [vec![100.0; 5], vec![100.0, 101.0, 102.0], vec![100.0]] {
        let html = render(&result_with_equity(&equity));
        let chart = Chart::drawdown(&html);
        chart.assert_values(&vec![0.0; equity.len()]);
        chart.assert_says("Max drawdown 0.00%");
        chart.assert_says("worst point none");
    }
}

#[test]
fn a_loss_too_small_to_read_is_not_drawn_as_a_crash() {
    let html = render(&result_with_equity(&[100.0, 99.99, 100.0]));
    let chart = Chart::drawdown(&html);
    chart.assert_values(&[0.0, -0.01, 0.0]);
    chart.assert_says("worst point 2026-01-01 01:00 UTC");
    assert!(
        chart.section.contains(">-1.0%</text>"),
        "the axis must reach a loss its labels can show"
    );
}

#[test]
fn a_bar_without_a_drawdown_is_left_out_instead_of_drawn_as_no_loss() {
    for missing in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut result = result_with_equity(&[100.0, 80.0, 70.0, 80.0, 100.0]);
        result.equity_curve[2].drawdown_pct = missing;
        result.metrics.max_drawdown_pct = 20.0;
        let html = render(&result);
        let chart = Chart::drawdown(&html);
        chart.assert_values(&[0.0, -20.0, -20.0, 0.0]);
        chart.assert_says("worst point 2026-01-01 01:00 UTC");
        chart.assert_says("1 bar without a drawdown value left out");
    }

    let mut result = result_with_equity(&[100.0, 80.0]);
    for point in &mut result.equity_curve {
        point.drawdown_pct = f64::NAN;
    }
    let html = render(&result);
    let section = between(&html, "<section id=\"drawdown\"", "</section>");
    assert!(section.contains("No drawdown points were recorded."));
    assert!(
        !section.contains("<svg"),
        "nothing is known, so nothing is drawn"
    );
}

#[test]
fn an_empty_curve_says_that_nothing_was_recorded() {
    let html = render(&result_with_equity(&[]));
    let section = between(&html, "<section id=\"drawdown\"", "</section>");
    assert!(section.contains("No drawdown points were recorded."));
    assert!(!section.contains("<svg"));
}

#[test]
fn the_frozen_study_shows_the_trough_of_its_raw_equity() {
    let (result, _) = frozen_result();
    let equity: Vec<f64> = result
        .equity_curve
        .iter()
        .map(|point| point.equity)
        .collect();
    let losses = losses(&equity);
    let deepest = losses.iter().copied().fold(0.0, f64::max);
    let at = losses
        .iter()
        .position(|loss| loss.total_cmp(&deepest).is_eq())
        .expect("the deepest loss is in the series");
    assert!(deepest > 1.0, "the study must have a loss to show");

    let html = render(&result);
    let chart = Chart::drawdown(&html);
    assert!(
        (chart.lowest().1 + deepest).abs() <= READING_ERROR_PCT,
        "raw equity loses {deepest}%, the chart shows {}%",
        chart.lowest().1
    );
    chart.assert_says(&format!("Max drawdown {deepest:.2}%"));
    chart.assert_says(&format!(
        "worst point {}",
        utc(result.equity_curve[at].time)
    ));
}

// ---------------------------------------------------------------------------
// Trade excursions (audit F09)
//
// A bar held to its close counts in full. The bar a trade left on counts only
// the price it left at, because the rest of that bar may come after the exit.
// Without the study's own bars nothing was measured, and the page must say so.
// ---------------------------------------------------------------------------

/// Hourly bars from their open, high, low and close.
fn bars(prices: &[[u32; 4]]) -> Vec<Candle> {
    prices
        .iter()
        .enumerate()
        .map(|(index, &[open, high, low, close])| {
            let price = |value: u32| value.to_string().parse().expect("a price");
            Candle {
                time: bar_time(index),
                open: price(open),
                high: price(high),
                low: price(low),
                close: price(close),
                volume: "1".parse().expect("a quantity"),
                trades: None,
            }
        })
        .collect()
}

fn number(price: ap_core::Price) -> f64 {
    price.to_string().parse().expect("a finite price")
}

/// A trade that entered at 100 on bar 1 and left at `exit_price` on `exit_bar`.
fn trade(
    side: TradeSide,
    exit_bar: usize,
    exit_price: f64,
    exit_reason: ExitReason,
) -> BacktestTrade {
    let gain = if side == TradeSide::Long {
        exit_price - 100.0
    } else {
        100.0 - exit_price
    };
    BacktestTrade {
        id: "BT-1".to_owned(),
        entry_time: bar_time(1),
        exit_time: bar_time(exit_bar),
        side,
        entry_price: 100.0,
        exit_price,
        qty: 1.0,
        gross_pnl: gain,
        fees: 0.0,
        slippage_cost: 0.0,
        net_pnl: gain,
        return_pct: gain,
        exit_reason,
    }
}

/// The result of a study that replayed `candles` and took `trades`.
fn study(candles: &[Candle], trades: Vec<BacktestTrade>) -> BacktestResult {
    let mut result = result_with_equity(&vec![100.0; candles.len()]);
    let first = number(candles[0].close);
    for (point, candle) in result.equity_curve.iter_mut().zip(candles) {
        point.benchmark = result.initial_capital * (number(candle.close) / first);
    }
    result.trades = trades;
    result
}

/// The MAE/MFE section of a page rendered with `candles`.
fn excursion_section(result: &BacktestResult, candles: &[Candle]) -> String {
    let html = render_html(&TearsheetInput {
        result,
        candles,
        reality_check: RealityCheckSection::Unavailable { reason: "test" },
        coverage: None,
    });
    between(&html, "<section id=\"mae-mfe\"", "</section>").to_owned()
}

/// One marked trade: its id, and MAE and MFE as its label says them and as the
/// chart's own axes place them.
#[derive(Debug)]
struct Mark {
    id: String,
    said: (f64, f64),
    drawn: (f64, f64),
}

fn marks(section: &str) -> Vec<Mark> {
    if !section.contains("<svg") {
        return Vec::new();
    }
    let labels = between(section, "<g class=\"grid\">", "</g>");
    // Horizontal labels are centred on their line, vertical ones sit beside it.
    let axis = |anchor: &str, coordinate: &str| {
        let ticks: Vec<(f64, f64)> = labels
            .split("<text ")
            .skip(1)
            .filter(|label| label.contains(anchor))
            .map(|label| {
                let value = between(label, "class=\"axis\">", "%</text>");
                let pixel = between(label, &format!("{coordinate}=\""), "\"");
                (
                    pixel.parse().expect("tick pixel"),
                    value.parse().expect("tick value"),
                )
            })
            .collect();
        let (first, last) = (ticks[0], ticks[ticks.len() - 1]);
        move |pixel: f64| first.1 + (pixel - first.0) * (last.1 - first.1) / (last.0 - first.0)
    };
    let (across, up) = (axis("\"middle\"", "x"), axis("\"end\"", "y"));
    section
        .split("<circle ")
        .skip(1)
        .map(|circle| {
            let pixel = |name: &str| -> f64 {
                between(circle, &format!("{name}=\""), "\"")
                    .parse()
                    .expect("a coordinate")
            };
            let said = |name: &str| -> f64 {
                between(circle, &format!("{name} "), "%")
                    .parse()
                    .expect("a percentage")
            };
            Mark {
                id: between(circle, "<title>", " ").to_owned(),
                said: (said("MAE"), said("MFE")),
                // The vertical labels are printed four pixels below their line.
                drawn: (across(pixel("cx")), up(pixel("cy") + 4.0)),
            }
        })
        .collect()
}

#[track_caller]
fn assert_excursion(candles: &[Candle], trade: &BacktestTrade, mae: f64, mfe: f64) {
    let section = excursion_section(&study(candles, vec![trade.clone()]), candles);
    let marks = marks(&section);
    assert_eq!(marks.len(), 1, "one trade, one mark: {marks:?}");
    let mark = &marks[0];
    assert!(
        (mark.said.0 - mae).abs() < 0.006 && (mark.said.1 - mfe).abs() < 0.006,
        "{:?} {:?}: expected MAE {mae} and MFE {mfe}, the page says {:?}",
        trade.side,
        trade.exit_reason,
        mark.said
    );
    assert!(
        (mark.drawn.0 - mae).abs() <= 2.0 * READING_ERROR_PCT
            && (mark.drawn.1 - mfe).abs() <= 2.0 * READING_ERROR_PCT,
        "expected MAE {mae} and MFE {mfe}, the chart places the trade at {:?}",
        mark.drawn
    );
}

#[test]
fn a_winner_shows_the_loss_it_sat_through_and_not_the_bar_it_left_on() {
    // Both make 10% and were 10% under water first. The bar they leave on
    // trades at 50 and 150 after its open, when neither holds a position.
    let long = bars(&[
        [100, 101, 99, 100],
        [100, 105, 90, 104],
        [104, 112, 103, 110],
        [110, 150, 50, 60],
    ]);
    let short = bars(&[
        [100, 101, 99, 100],
        [100, 110, 95, 96],
        [96, 97, 88, 90],
        [90, 150, 50, 140],
    ]);
    for reason in [ExitReason::Signal, ExitReason::Liquidation] {
        assert_excursion(
            &long,
            &trade(TradeSide::Long, 3, 110.0, reason),
            -10.0,
            12.0,
        );
        assert_excursion(
            &short,
            &trade(TradeSide::Short, 3, 90.0, reason),
            -10.0,
            12.0,
        );
    }
}

#[test]
fn a_gap_at_the_exit_open_is_part_of_the_excursion() {
    // Held bars never lose more than 2%; the exit fill does. No trade may
    // report a smaller adverse excursion than the loss it realized.
    let long = bars(&[[100, 101, 99, 100], [100, 104, 98, 103], [80, 81, 79, 80]]);
    let short = bars(&[
        [100, 101, 99, 100],
        [100, 102, 96, 97],
        [120, 121, 119, 120],
    ]);
    let exit = ExitReason::Signal;
    assert_excursion(&long, &trade(TradeSide::Long, 2, 80.0, exit), -20.0, 4.0);
    assert_excursion(&short, &trade(TradeSide::Short, 2, 120.0, exit), -20.0, 4.0);

    // And no smaller favorable excursion than the gain.
    assert_excursion(&short, &trade(TradeSide::Long, 2, 120.0, exit), -4.0, 20.0);
    assert_excursion(&long, &trade(TradeSide::Short, 2, 80.0, exit), -4.0, 20.0);
}

#[test]
fn a_stopped_trade_never_shows_prices_beyond_its_stop() {
    // The stop fills on the way to the low, so the trade never saw the low.
    let long = bars(&[[100, 101, 99, 100], [100, 104, 98, 99], [99, 130, 60, 65]]);
    let short = bars(&[
        [100, 101, 99, 100],
        [100, 102, 96, 101],
        [101, 140, 70, 135],
    ]);
    let stop = ExitReason::StopLoss;
    assert_excursion(&long, &trade(TradeSide::Long, 2, 95.0, stop), -5.0, 4.0);
    assert_excursion(&short, &trade(TradeSide::Short, 2, 105.0, stop), -5.0, 4.0);

    // Stopped on the bar it entered: only the stop is known.
    let entry_bar = bars(&[[100, 101, 99, 100], [100, 130, 60, 65]]);
    assert_excursion(
        &entry_bar,
        &trade(TradeSide::Long, 1, 95.0, stop),
        -5.0,
        0.0,
    );
}

#[test]
fn a_trade_held_to_the_end_of_the_data_counts_its_last_bar() {
    let candles = bars(&[
        [100, 101, 99, 100],
        [100, 104, 98, 103],
        [103, 120, 85, 110],
    ]);
    let end = ExitReason::EndOfData;
    assert_excursion(
        &candles,
        &trade(TradeSide::Long, 2, 110.0, end),
        -15.0,
        20.0,
    );
    assert_excursion(
        &candles,
        &trade(TradeSide::Short, 2, 110.0, end),
        -20.0,
        15.0,
    );

    let entry_bar = bars(&[[100, 101, 99, 100], [100, 120, 85, 110]]);
    assert_excursion(
        &entry_bar,
        &trade(TradeSide::Long, 1, 110.0, end),
        -15.0,
        20.0,
    );
}

#[test]
fn bars_that_are_not_the_ones_replayed_make_excursions_unavailable() {
    let replayed = bars(&[
        [100, 101, 99, 100],
        [100, 105, 90, 104],
        [104, 112, 103, 110],
        [110, 111, 109, 110],
    ]);
    let result = study(
        &replayed,
        vec![trade(TradeSide::Long, 3, 110.0, ExitReason::Signal)],
    );
    let without = |index: usize| {
        let mut rest = replayed.clone();
        rest.remove(index);
        rest
    };
    let mut extra = replayed.clone();
    extra.push(Candle {
        time: bar_time(4),
        ..extra[3]
    });
    let mut late = replayed.clone();
    late[2].time += jiff::SignedDuration::from_mins(1);
    let mut other_venue = replayed.clone();
    other_venue[2].close = "111".parse().expect("a price");

    let wrong_bar = "The bar at 2026-01-01 02:00 UTC is not the one this study replayed";
    for (candles, reason) in [
        (Vec::new(), "without the price bars of this study"),
        (without(0), "3 bars were supplied and this study replayed 4"),
        (without(2), "3 bars were supplied and this study replayed 4"),
        (without(3), "3 bars were supplied and this study replayed 4"),
        (extra, "5 bars were supplied and this study replayed 4"),
        (late, wrong_bar),
        (other_venue, wrong_bar),
    ] {
        let section = excursion_section(&result, &candles);
        assert!(section.contains("UNAVAILABLE"), "{reason}: {section}");
        assert!(section.contains(reason), "{reason}: {section}");
        assert!(
            !section.contains("<svg") && !section.contains("<circle"),
            "{reason}: nothing was measured, so nothing is drawn"
        );
        assert!(
            !section.contains("counts in full"),
            "{reason}: the caption describes a measurement that was not made"
        );
    }
    assert_eq!(marks(&excursion_section(&result, &replayed)).len(), 1);
}

#[test]
fn a_trade_that_cannot_be_measured_is_left_out_and_counted() {
    let candles = bars(&[
        [100, 101, 99, 100],
        [100, 105, 90, 104],
        [104, 112, 103, 110],
    ]);
    let good = trade(TradeSide::Long, 2, 104.0, ExitReason::Signal);
    let broken = |change: fn(&mut BacktestTrade)| {
        let mut trade = good.clone();
        trade.id = "BT-2".to_owned();
        change(&mut trade);
        trade
    };
    for bad in [
        broken(|trade| trade.entry_price = 0.0),
        broken(|trade| trade.entry_price = f64::NAN),
        broken(|trade| trade.exit_price = f64::NAN),
        broken(|trade| trade.entry_time = bar_time(9)),
        broken(|trade| trade.exit_time = bar_time(9)),
        broken(|trade| trade.exit_time = bar_time(0)),
    ] {
        let section =
            excursion_section(&study(&candles, vec![good.clone(), bad.clone()]), &candles);
        let ids: Vec<String> = marks(&section).into_iter().map(|mark| mark.id).collect();
        assert_eq!(ids, ["BT-1"], "{bad:?}");
        assert!(
            section.contains("1 trade could not be measured"),
            "{section}"
        );

        let section = excursion_section(&study(&candles, vec![bad]), &candles);
        assert!(section.contains("UNAVAILABLE"), "{section}");
        assert!(!section.contains("<svg"), "{section}");
    }
}

#[test]
fn the_frozen_study_shows_the_excursions_of_its_raw_bars() {
    let (result, candles) = frozen_result();
    let marks = marks(&excursion_section(&result, &candles));
    assert_eq!(marks.len(), result.trades.len());

    let mut winners_that_dipped = 0;
    for (mark, trade) in marks.iter().zip(&result.trades) {
        assert_eq!(mark.id, trade.id);
        assert_eq!(trade.side, TradeSide::Long);
        let (mut low, mut high) = (trade.exit_price, trade.exit_price);
        for candle in &candles {
            let held_to_close = candle.time >= trade.entry_time
                && (candle.time < trade.exit_time
                    || candle.time == trade.exit_time
                        && trade.exit_reason == ExitReason::EndOfData);
            if held_to_close {
                low = low.min(number(candle.low));
                high = high.max(number(candle.high));
            }
        }
        let percent = |price: f64| (price - trade.entry_price) / trade.entry_price * 100.0;
        let (mae, mfe) = (percent(low).min(0.0), percent(high).max(0.0));
        assert!(
            (mark.said.0 - mae).abs() < 0.006 && (mark.said.1 - mfe).abs() < 0.006,
            "{}: raw bars give MAE {mae} and MFE {mfe}, the page says {:?}",
            trade.id,
            mark.said
        );
        assert!(
            mark.said.0 <= trade.return_pct + 0.006 && trade.return_pct <= mark.said.1 + 0.006,
            "{}: a realized return of {}% lies outside {:?}",
            trade.id,
            trade.return_pct,
            mark.said
        );
        if trade.return_pct > 0.0 && mae < -0.05 {
            winners_that_dipped += 1;
        }
    }
    assert!(winners_that_dipped > 0, "the study must have one to show");
}
