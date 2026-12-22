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
    BacktestRequest, BacktestResult, EquityPoint, MAX_TEARSHEET_BYTES, RealityCheckSection,
    TearsheetInput, render_html, run_historical_backtest, suggested_file_name,
};
use ap_core::enums::{ProviderId, Timeframe};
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
    });
    assert!(html.contains("no candles supplied"));
    assert!(html.contains("id=\"mae-mfe\""));
    // Without candles the scatter falls back to exit-price returns instead of
    // dropping the section, so trades still get a mark.
    assert!(html.contains("<circle"));

    let full = render_html(&TearsheetInput {
        result: &result,
        candles: &candles,
        reality_check: RealityCheckSection::Unavailable { reason: "test" },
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
