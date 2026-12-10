//! Golden parity for the pure render primitives.
//!
//! Every test loads one frozen file from `fixtures/golden/render/**`, rebuilds
//! the reference's input from the frozen `btc_1h` dataset and the exporter's
//! documented synthetic cases, and compares the rendered value exactly:
//! strings character for character, models field for field, and `f64` by its
//! exact IEEE value. The fixture is the specification; nothing here writes to
//! or rewrites a golden file.
//!
//! All seventeen `render/` fixtures are exercised by name, plus an inventory
//! test that fails if one disappears or a new one is added without a test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::float_cmp)] // parity means the reference's exact IEEE doubles
#![allow(clippy::cast_precision_loss)] // the exporter's synthetic curve is f64 by definition

use std::path::{Path, PathBuf};

use ap_core::types::Candle;
use ap_strategy::IndicatorSnapshot;
use ap_testkit::{DatasetFixtures, GoldenFixtures, deserialize_value};
use ap_tui::widgets::chart::{
    self, ChartCandle, ChartIndicators, ChartMode, ChartOverlays, ChartStructure, DrawdownPoint,
    EquityPoint, MarketChartParams, RenderedChart, SupertrendBias,
};
use ap_tui::widgets::clock;
use ap_tui::widgets::gauge;
use ap_tui::widgets::price::{self, PriceVisualizerModel, PriceVisualizerOptions};
use ap_tui::widgets::spark;
use ap_tui::widgets::telemetry::{
    TelemetryCard, TelemetryIndicators, TelemetryOrderBook, TelemetryPortfolio, TelemetryQuote,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Reference tag and commit every fixture must declare.
const SOURCE_TAG: &str = "web-reference-v0";
const SOURCE_COMMIT: &str = "1689d0f49b4ade94708b9fce824d31ac45e7e38c";

/// Number of frozen files under `fixtures/golden/render`.
const RENDER_FIXTURE_COUNT: usize = 17;

/// Loads a render fixture and verifies its provenance and function name.
fn render_fixture(file: &str, function: &str) -> Value {
    let fixtures = GoldenFixtures::new();
    let relative = Path::new("render").join(file);
    let document = fixtures
        .read_json(&relative)
        .unwrap_or_else(|error| panic!("{file}: {error}"));
    assert_eq!(document["schema"].as_u64(), Some(1), "{file}: schema");
    assert_eq!(document["source_tag"], SOURCE_TAG, "{file}: source tag");
    assert_eq!(
        document["source_commit"], SOURCE_COMMIT,
        "{file}: source commit"
    );
    assert_eq!(document["function"], function, "{file}: function");
    document
}

/// Deserializes a fixture payload into the same model the renderer returns.
fn typed<T: DeserializeOwned>(value: &Value, context: &str) -> T {
    deserialize_value(value, context).unwrap_or_else(|error| panic!("{context}: {error}"))
}

/// Converts an exact decimal field into the reference's IEEE double.
///
/// The reference's dataset JSON stores numbers; `ap-core` stores the same value
/// as an exact decimal. Its decimal text parses to the identical double that
/// `JSON.parse` produces (D-017), so the chart math sees the same inputs.
fn decimal_as_f64<T: std::fmt::Display>(value: T) -> f64 {
    value
        .to_string()
        .parse()
        .unwrap_or_else(|error| panic!("decimal `{value}` is not a number: {error}"))
}

/// Converts one frozen candle into the chart's numeric view.
fn chart_candle(candle: &Candle) -> ChartCandle {
    ChartCandle {
        time: candle.time.as_millisecond(),
        open: decimal_as_f64(candle.open.amount()),
        high: decimal_as_f64(candle.high.amount()),
        low: decimal_as_f64(candle.low.amount()),
        close: decimal_as_f64(candle.close.amount()),
        volume: decimal_as_f64(candle.volume.amount()),
    }
}

/// Loads the trailing `count` bars of the frozen `btc_1h` dataset.
fn btc_last(count: usize) -> Vec<Candle> {
    let dataset = DatasetFixtures::new()
        .load("btc_1h")
        .expect("btc_1h dataset loads");
    assert!(
        dataset.candles.len() >= count,
        "btc_1h has {} bars, need {count}",
        dataset.candles.len()
    );
    let start = dataset.candles.len() - count;
    dataset.candles[start..].to_vec()
}

/// Numeric chart candles for the trailing `count` bars of `btc_1h`.
fn btc_chart_candles(count: usize) -> Vec<ChartCandle> {
    btc_last(count).iter().map(chart_candle).collect()
}

/// Rebuilds the indicator input `computeIndicatorSnapshot` produced.
///
/// The exporter calls it on the same 140-bar slice, so the series are the
/// parity-tested `ap-strategy` snapshot. The chart also reads the floor-pivot
/// `R1`/`S1` levels, which live in the reference snapshot's `structure` block
/// and are not part of the strategy snapshot; they are recomputed here exactly
/// as `computeIndicatorSnapshot` does from the second-to-last candle.
fn chart_indicators(snapshot: &IndicatorSnapshot, candles: &[Candle]) -> ChartIndicators {
    let (r1, s1) = structure_levels(candles);
    ChartIndicators {
        ema20: snapshot.ema20.clone(),
        ema50: snapshot.ema50.clone(),
        vwap: snapshot.vwap.clone(),
        bb_upper: snapshot.bb_upper.clone(),
        bb_lower: snapshot.bb_lower.clone(),
        keltner_upper: snapshot.keltner_upper.clone(),
        keltner_lower: snapshot.keltner_lower.clone(),
        supertrend: Vec::new(),
        supertrend_dir: snapshot
            .supertrend_dir
            .iter()
            .map(|direction| {
                (*direction).map(|value| {
                    if value.as_str() == "UP" {
                        SupertrendBias::Up
                    } else {
                        SupertrendBias::Down
                    }
                })
            })
            .collect(),
        ichimoku_tenkan: snapshot.ichimoku_tenkan.clone(),
        ichimoku_kijun: snapshot.ichimoku_kijun.clone(),
        structure: ChartStructure {
            r1: Some(r1),
            s1: Some(s1),
        },
    }
}

/// Floor-pivot `R1`/`S1` from the second-to-last candle, as in the reference.
fn structure_levels(candles: &[Candle]) -> (f64, f64) {
    assert!(candles.len() >= 2, "structure needs two candles");
    let previous = &candles[candles.len() - 2];
    let high = decimal_as_f64(previous.high.amount());
    let low = decimal_as_f64(previous.low.amount());
    let close = decimal_as_f64(previous.close.amount());
    let pivot = (high + low + close) / 3.0;
    (2.0 * pivot - low, 2.0 * pivot - high)
}

/// Last defined value of an indicator series.
fn last_value(series: &[Option<f64>]) -> Option<f64> {
    series.iter().rev().find_map(|value| *value)
}

/// Builds the chart parameters for a fixture case.
fn market_chart_params<'a>(
    candles: &'a [ChartCandle],
    indicators: &'a ChartIndicators,
    document: &Value,
    width_cols: usize,
    height_rows: usize,
) -> MarketChartParams<'a> {
    let input = &document["input"];
    MarketChartParams {
        candles,
        indicators,
        mode: match input["mode"].as_str().expect("mode") {
            "CANDLE" => ChartMode::Candle,
            "HEIKIN_ASHI" => ChartMode::HeikinAshi,
            "LINE" => ChartMode::Line,
            "AREA" => ChartMode::Area,
            other => panic!("unsupported chart mode {other}"),
        },
        bars_per_column: 1,
        overlays: ChartOverlays {
            ema20: input["overlays"]["ema20"].as_bool().unwrap_or(false),
            ema50: input["overlays"]["ema50"].as_bool().unwrap_or(false),
            vwap: input["overlays"]["vwap"].as_bool().unwrap_or(false),
            bbands: input["overlays"]["bbands"].as_bool().unwrap_or(false),
            sr_levels: input["overlays"]["srLevels"].as_bool().unwrap_or(false),
            supertrend: input["overlays"]["supertrend"].as_bool().unwrap_or(false),
            ichimoku: input["overlays"]["ichimoku"].as_bool().unwrap_or(false),
            keltner: input["overlays"]["keltner"].as_bool().unwrap_or(false),
        },
        strict_ascii: input["strictAscii"].as_bool().expect("strictAscii"),
        width_cols,
        height_rows,
        pan_offset: 0,
        precision: 2,
        cursor_col: None,
        entry_price: None,
    }
}

/// Compares a rendered chart with the reference output, reporting coordinates.
fn assert_chart_matches(actual: &RenderedChart, expected: &RenderedChart, context: &str) {
    assert_eq!(
        actual.rows.len(),
        expected.rows.len(),
        "{context}: row count"
    );
    for (row_index, (actual_row, expected_row)) in
        actual.rows.iter().zip(&expected.rows).enumerate()
    {
        assert_eq!(
            actual_row.price_label, expected_row.price_label,
            "{context}: row {row_index} price label"
        );
        assert_eq!(
            actual_row.cells.len(),
            expected_row.cells.len(),
            "{context}: row {row_index} cell count"
        );
        for (column, (actual_cell, expected_cell)) in
            actual_row.cells.iter().zip(&expected_row.cells).enumerate()
        {
            assert_eq!(
                actual_cell, expected_cell,
                "{context}: row {row_index}, column {column}"
            );
        }
    }
    assert_eq!(
        actual.volume_row.len(),
        expected.volume_row.len(),
        "{context}: volume row length"
    );
    for (column, (actual_cell, expected_cell)) in actual
        .volume_row
        .iter()
        .zip(&expected.volume_row)
        .enumerate()
    {
        assert_eq!(
            actual_cell, expected_cell,
            "{context}: volume column {column}"
        );
    }
    assert_eq!(actual.time_axis, expected.time_axis, "{context}: time axis");
    assert_eq!(
        actual.start_index, expected.start_index,
        "{context}: start index"
    );
    assert_eq!(actual.min_price, expected.min_price, "{context}: min price");
    assert_eq!(actual.max_price, expected.max_price, "{context}: max price");
    assert_eq!(
        actual.visible_candles.len(),
        expected.visible_candles.len(),
        "{context}: visible candle count"
    );
    for (index, (actual_candle, expected_candle)) in actual
        .visible_candles
        .iter()
        .zip(&expected.visible_candles)
        .enumerate()
    {
        assert_eq!(
            actual_candle, expected_candle,
            "{context}: visible candle {index}"
        );
    }
}

/// The exporter's 240-point synthetic equity/drawdown series.
fn synthetic_curve() -> Vec<(f64, f64)> {
    (0..240)
        .map(|index| {
            let step = f64::from(index);
            let equity = 100_000.0 + step * 40.0 + (step / 7.0).sin() * 1_500.0;
            let peak = 100_000.0 + step * 40.0 + 1_500.0;
            (equity, ((peak - equity) / peak) * 100.0)
        })
        .collect()
}

#[test]
fn chart_candle_unicode_matches_reference() {
    let document = render_fixture("chart_candle_unicode.json.gz", "renderAsciiMarketChart");
    let candles = btc_last(140);
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let views: Vec<ChartCandle> = candles.iter().map(chart_candle).collect();
    let indicators = chart_indicators(&snapshot, &candles);
    let params = market_chart_params(&views, &indicators, &document, 80, 20);
    let actual = chart::render_market_chart(&params);
    let expected: RenderedChart = typed(&document["output"], "chart_candle_unicode");
    assert_eq!(actual.min_price, expected.min_price, "min price");
    assert_eq!(actual.max_price, expected.max_price, "max price");
    assert_chart_matches(&actual, &expected, "chart_candle_unicode");
}

#[test]
fn chart_heikin_strict_matches_reference() {
    let document = render_fixture("chart_heikin_strict.json.gz", "renderAsciiMarketChart");
    let candles = btc_last(140);
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let views: Vec<ChartCandle> = candles.iter().map(chart_candle).collect();
    let indicators = chart_indicators(&snapshot, &candles);
    let params = market_chart_params(&views, &indicators, &document, 60, 14);
    let actual = chart::render_market_chart(&params);
    let expected: RenderedChart = typed(&document["output"], "chart_heikin_strict");
    assert_chart_matches(&actual, &expected, "chart_heikin_strict");
}

#[test]
fn clock_compact_unicode_matches_reference() {
    let document = render_fixture("clock_compact_unicode.json", "renderCompactBlockTime");
    let text = document["input"]["text"].as_str().expect("text");
    let strict = document["input"]["strictAscii"].as_bool().expect("strict");
    let expected: String = typed(&document["output"], "clock_compact_unicode");
    assert_eq!(clock::render_compact_block_time(text, strict), expected);
}

#[test]
fn clock_compact_strict_matches_reference() {
    let document = render_fixture("clock_compact_strict.json", "renderCompactBlockTime");
    let text = document["input"]["text"].as_str().expect("text");
    let strict = document["input"]["strictAscii"].as_bool().expect("strict");
    let expected: String = typed(&document["output"], "clock_compact_strict");
    assert_eq!(clock::render_compact_block_time(text, strict), expected);
}

#[test]
fn equity_curve_unicode_matches_reference() {
    let document = render_fixture("equity_curve_unicode.json", "renderAsciiEquityCurve");
    let input = &document["input"];
    let points: Vec<EquityPoint> = synthetic_curve()
        .into_iter()
        .map(|(equity, drawdown_pct)| EquityPoint {
            equity,
            drawdown_pct,
        })
        .collect();
    let actual = chart::render_equity_curve(
        &points,
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        usize::try_from(input["height"].as_u64().expect("height")).expect("height fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: Vec<String> = typed(&document["output"], "equity_curve_unicode");
    assert_eq!(actual, expected);
}

#[test]
fn equity_curve_strict_matches_reference() {
    let document = render_fixture("equity_curve_strict.json", "renderAsciiEquityCurve");
    let input = &document["input"];
    let points: Vec<EquityPoint> = synthetic_curve()
        .into_iter()
        .map(|(equity, drawdown_pct)| EquityPoint {
            equity,
            drawdown_pct,
        })
        .collect();
    let actual = chart::render_equity_curve(
        &points,
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        usize::try_from(input["height"].as_u64().expect("height")).expect("height fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: Vec<String> = typed(&document["output"], "equity_curve_strict");
    assert_eq!(actual, expected);
}

#[test]
fn drawdown_curve_unicode_matches_reference() {
    let document = render_fixture("drawdown_curve_unicode.json", "renderAsciiDrawdownCurve");
    let input = &document["input"];
    let points: Vec<DrawdownPoint> = synthetic_curve()
        .into_iter()
        .map(|(_, drawdown_pct)| DrawdownPoint { drawdown_pct })
        .collect();
    let actual = chart::render_drawdown_curve(
        &points,
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        usize::try_from(input["height"].as_u64().expect("height")).expect("height fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: Vec<String> = typed(&document["output"], "drawdown_curve_unicode");
    assert_eq!(actual, expected);
}

#[test]
fn drawdown_curve_strict_matches_reference() {
    let document = render_fixture("drawdown_curve_strict.json", "renderAsciiDrawdownCurve");
    let input = &document["input"];
    let points: Vec<DrawdownPoint> = synthetic_curve()
        .into_iter()
        .map(|(_, drawdown_pct)| DrawdownPoint { drawdown_pct })
        .collect();
    let actual = chart::render_drawdown_curve(
        &points,
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        usize::try_from(input["height"].as_u64().expect("height")).expect("height fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: Vec<String> = typed(&document["output"], "drawdown_curve_strict");
    assert_eq!(actual, expected);
}

#[test]
fn gauge_unicode_matches_reference() {
    let document = render_fixture("gauge_unicode.json", "renderDensityGauge");
    let input = &document["input"];
    let actual = gauge::render_density_gauge(
        input["value"].as_f64().expect("value"),
        input["max"].as_f64().expect("max"),
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: String = typed(&document["output"], "gauge_unicode");
    assert_eq!(actual, expected);
}

#[test]
fn gauge_strict_matches_reference() {
    let document = render_fixture("gauge_strict.json", "renderDensityGauge");
    let input = &document["input"];
    let actual = gauge::render_density_gauge(
        input["value"].as_f64().expect("value"),
        input["max"].as_f64().expect("max"),
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: String = typed(&document["output"], "gauge_strict");
    assert_eq!(actual, expected);
}

#[test]
fn spark_tape_unicode_matches_reference() {
    let document = render_fixture("spark_tape_unicode.json", "renderDensitySparkTape");
    let input = &document["input"];
    let values: Vec<f64> = input["values"]
        .as_array()
        .expect("values")
        .iter()
        .map(|value| value.as_f64().expect("value"))
        .collect();
    let actual = spark::render_density_spark_tape(
        &values,
        input["max"].as_f64().expect("max"),
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: String = typed(&document["output"], "spark_tape_unicode");
    assert_eq!(actual, expected);
}

#[test]
fn spark_tape_strict_matches_reference() {
    let document = render_fixture("spark_tape_strict.json", "renderDensitySparkTape");
    let input = &document["input"];
    let values: Vec<f64> = input["values"]
        .as_array()
        .expect("values")
        .iter()
        .map(|value| value.as_f64().expect("value"))
        .collect();
    let actual = spark::render_density_spark_tape(
        &values,
        input["max"].as_f64().expect("max"),
        usize::try_from(input["width"].as_u64().expect("width")).expect("width fits"),
        input["strictAscii"].as_bool().expect("strict"),
    );
    let expected: String = typed(&document["output"], "spark_tape_strict");
    assert_eq!(actual, expected);
}

#[test]
fn sparkline_unicode_matches_reference() {
    let document = render_fixture("sparkline_unicode.json", "renderSparkline");
    let closes: Vec<f64> = btc_chart_candles(40)
        .iter()
        .map(|candle| candle.close)
        .collect();
    let actual = spark::render_sparkline(&closes, false);
    let expected: String = typed(&document["output"], "sparkline_unicode");
    assert_eq!(actual, expected);
}

#[test]
fn sparkline_strict_matches_reference() {
    let document = render_fixture("sparkline_strict.json", "renderSparkline");
    let closes: Vec<f64> = btc_chart_candles(40)
        .iter()
        .map(|candle| candle.close)
        .collect();
    let actual = spark::render_sparkline(&closes, true);
    let expected: String = typed(&document["output"], "sparkline_strict");
    assert_eq!(actual, expected);
}

#[test]
// The direction type lives in `ap-indicators`, which is not a direct
// dependency of `ap-tui`, so the method reference clippy suggests cannot be
// named here.
#[allow(clippy::redundant_closure_for_method_calls)]
fn telemetry_card_strict_matches_reference() {
    let document = render_fixture("telemetry_card_strict.json", "renderAsciiTelemetryCard");
    let input = &document["input"];
    let symbol = input["symbol"].as_str().expect("symbol");
    let timeframe = input["timeframe"].as_str().expect("timeframe");
    let strict = input["strictAscii"].as_bool().expect("strict");

    let candles = btc_last(140);
    let snapshot = IndicatorSnapshot::from_candles(&candles);
    let last_close = decimal_as_f64(candles[candles.len() - 1].close.amount());
    let regime = reference_regime(&snapshot, &candles, last_close);
    let direction = snapshot
        .supertrend_dir
        .iter()
        .rev()
        .find_map(|value| *value)
        .map_or("--", |value| value.as_str());

    // The quote, book, and portfolio templates are fixed in the frozen
    // exporter (`scripts/export-golden-fixtures.ts`); only the last close is
    // read from the dataset, exactly as the exporter does.
    let card = TelemetryCard {
        symbol,
        timeframe,
        quote: Some(TelemetryQuote {
            provider: "HYPERLIQUID",
            price: Some(last_close),
            change_pct_24h: Some(0.84),
            status: "LIVE",
        }),
        indicators: Some(TelemetryIndicators {
            rsi14: last_value(&snapshot.rsi14),
            stoch_k: last_value(&snapshot.stoch_k),
            adx14: last_value(&snapshot.adx14),
            supertrend_dir: Some(direction),
            regime: Some(regime.as_str()),
        }),
        order_book: Some(TelemetryOrderBook {
            imbalance_ratio: Some(0.21),
            spread_bps: Some(0.17),
        }),
        portfolio: Some(TelemetryPortfolio {
            equity_usd: 104_250.0,
            drawdown_pct: 0.0,
            position_count: 1,
        }),
        strict_ascii: strict,
    };
    let expected: String = typed(&document["output"], "telemetry_card_strict");
    assert_eq!(card.render(), expected);
}

#[test]
fn price_visualizer_unicode_matches_reference() {
    let document = render_fixture(
        "price_visualizer_unicode.json",
        "buildAsciiPriceVisualizerModel",
    );
    assert_price_visualizer(&document, "price_visualizer_unicode");
}

#[test]
fn price_visualizer_strict_matches_reference() {
    let document = render_fixture(
        "price_visualizer_strict.json",
        "buildAsciiPriceVisualizerModel",
    );
    assert_price_visualizer(&document, "price_visualizer_strict");
}

/// Rebuilds the price-visualizer input and compares the full model.
fn assert_price_visualizer(document: &Value, context: &str) {
    let input = &document["input"];
    let candles = btc_chart_candles(140);
    let quote_price = candles.last().map(|candle| candle.close);
    let options = PriceVisualizerOptions {
        symbol: input["symbol"].as_str().expect("symbol"),
        timeframe: input["timeframe"].as_str().expect("timeframe"),
        candles: &candles,
        quote_price,
        window_bars: Some(
            usize::try_from(input["windowBars"].as_u64().expect("windowBars"))
                .expect("window fits"),
        ),
        rows: Some(usize::try_from(input["rows"].as_u64().expect("rows")).expect("rows fit")),
        strict_ascii: input["strictAscii"].as_bool().expect("strict"),
    };
    let actual = price::build_price_visualizer_model(&options).expect("model");
    let expected: PriceVisualizerModel = typed(&document["output"], context);

    assert_eq!(actual.symbol, expected.symbol, "{context}: symbol");
    assert_eq!(actual.timeframe, expected.timeframe, "{context}: timeframe");
    assert_eq!(actual.rows, expected.rows, "{context}: rows");
    assert_eq!(
        actual.columns.len(),
        expected.columns.len(),
        "{context}: column count"
    );
    for (index, (actual_column, expected_column)) in
        actual.columns.iter().zip(&expected.columns).enumerate()
    {
        assert_eq!(actual_column, expected_column, "{context}: column {index}");
    }
    assert_eq!(actual.sparkline, expected.sparkline, "{context}: sparkline");
    assert_eq!(
        actual.volume_line, expected.volume_line,
        "{context}: volume line"
    );
    assert_eq!(actual.min_price, expected.min_price, "{context}: min price");
    assert_eq!(actual.max_price, expected.max_price, "{context}: max price");
    assert_eq!(actual.mid_price, expected.mid_price, "{context}: mid price");
    assert_eq!(
        actual.mean_price, expected.mean_price,
        "{context}: mean price"
    );
    assert_eq!(
        actual.start_price, expected.start_price,
        "{context}: start price"
    );
    assert_eq!(actual.end_price, expected.end_price, "{context}: end price");
    assert_eq!(
        actual.window_change_pct, expected.window_change_pct,
        "{context}: window change"
    );
    assert_eq!(actual.range_pct, expected.range_pct, "{context}: range");
    assert_eq!(
        actual.y_axis_labels, expected.y_axis_labels,
        "{context}: y-axis labels"
    );
    assert_eq!(
        actual.copyable_ascii, expected.copyable_ascii,
        "{context}: copyable ASCII"
    );
}

/// Recomputes the reference snapshot's `regime.classification`.
///
/// `renderAsciiTelemetryCard` reads `indicators.regime.classification` and
/// `latest.*` from `computeIndicatorSnapshot`; [`IndicatorSnapshot`] carries
/// the series but not those summary blocks. The branch order and thresholds
/// below are the reference's, including its ATR% and autocorrelation gates.
fn reference_regime(snapshot: &IndicatorSnapshot, candles: &[Candle], last_close: f64) -> String {
    let atr = last_value(&snapshot.atr14);
    let atr_pct = atr
        .filter(|_| last_close != 0.0)
        .map(|atr| atr / last_close * 100.0);
    let volatility_state = match atr_pct {
        Some(atr_pct) if atr_pct > 1.8 => "HIGH",
        Some(atr_pct) if atr_pct < 0.35 => "LOW",
        _ => "NORMAL",
    };

    let (Some(ema20), Some(ema50)) = (last_value(&snapshot.ema20), last_value(&snapshot.ema50))
    else {
        return "INSUFFICIENT_DATA".to_owned();
    };
    if candles.len() < 30 {
        return "INSUFFICIENT_DATA".to_owned();
    }
    let trend_slope = (ema20 - ema50) / ema50;
    let adx = last_value(&snapshot.adx14).unwrap_or(18.0);
    if volatility_state == "HIGH" && adx < 20.0 {
        return "HIGH_VOLATILITY".to_owned();
    }
    if adx >= 22.0 && trend_slope > 0.001 {
        return "TRENDING_UP".to_owned();
    }
    if adx >= 22.0 && trend_slope < -0.001 {
        return "TRENDING_DOWN".to_owned();
    }
    let autocorrelation = autocorrelation_lag_one(candles);
    if autocorrelation.is_some_and(|value| value < -0.15) {
        return "MEAN_REVERTING".to_owned();
    }
    if volatility_state == "LOW" {
        return "LOW_VOLATILITY".to_owned();
    }
    "RANGE_BOUND".to_owned()
}

/// Lag-1 autocorrelation of the last 30 log returns, as the reference computes
/// it: Pearson correlation of the window with itself shifted by one.
fn autocorrelation_lag_one(candles: &[Candle]) -> Option<f64> {
    let closes: Vec<f64> = candles
        .iter()
        .map(|candle| decimal_as_f64(candle.close.amount()))
        .collect();
    let mut returns = Vec::with_capacity(closes.len().saturating_sub(1));
    for window in closes.windows(2) {
        if window[0] > 0.0 && window[1] > 0.0 {
            returns.push((window[1] / window[0]).ln());
        }
    }
    if returns.len() < 20 {
        return None;
    }
    let tail = &returns[returns.len() - 30..];
    let left = &tail[..tail.len() - 1];
    let right = &tail[1..];
    if left.len() < 5 {
        return None;
    }
    let mean_left = left.iter().sum::<f64>() / left.len() as f64;
    let mean_right = right.iter().sum::<f64>() / right.len() as f64;
    let mut numerator = 0.0;
    let mut variance_left = 0.0;
    let mut variance_right = 0.0;
    for (a, b) in left.iter().zip(right) {
        let da = a - mean_left;
        let db = b - mean_right;
        numerator += da * db;
        variance_left += da * da;
        variance_right += db * db;
    }
    let denominator = (variance_left * variance_right).sqrt();
    if denominator > 0.0 {
        Some(numerator / denominator)
    } else {
        // The reference's `calcPearsonCorrelation` returns zero, not null, for
        // a degenerate window.
        Some(0.0)
    }
}

#[test]
fn render_fixture_inventory_is_complete() {
    let fixtures = GoldenFixtures::new();
    let mut names: Vec<String> = fixtures
        .json_files()
        .expect("fixture tree lists")
        .into_iter()
        .filter(|path| {
            path.parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "render")
        })
        .map(|path| {
            path.file_name()
                .expect("fixture file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names.len(), RENDER_FIXTURE_COUNT, "render fixture count");

    let mut expected = vec![
        "chart_candle_unicode.json.gz",
        "chart_heikin_strict.json.gz",
        "clock_compact_strict.json",
        "clock_compact_unicode.json",
        "drawdown_curve_strict.json",
        "drawdown_curve_unicode.json",
        "equity_curve_strict.json",
        "equity_curve_unicode.json",
        "gauge_strict.json",
        "gauge_unicode.json",
        "price_visualizer_strict.json",
        "price_visualizer_unicode.json",
        "spark_tape_strict.json",
        "spark_tape_unicode.json",
        "sparkline_strict.json",
        "sparkline_unicode.json",
        "telemetry_card_strict.json",
    ];
    expected.sort_unstable();
    assert_eq!(names, expected, "render fixture inventory");

    for name in names {
        let relative: PathBuf = Path::new("render").join(&name);
        let document = fixtures
            .read_json(&relative)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(document["schema"].as_u64(), Some(1), "{name}: schema");
        assert_eq!(document["source_tag"], SOURCE_TAG, "{name}: source tag");
        assert_eq!(
            document["source_commit"], SOURCE_COMMIT,
            "{name}: source commit"
        );
    }
}
