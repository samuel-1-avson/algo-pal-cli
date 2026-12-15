//! Offline tearsheet tests: every user-supplied label is HTML-escaped, the
//! document carries no external resource, stays under the artifact budget, and
//! always includes each required research section.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::too_many_lines
)]

use ap_backtest::{
    BacktestRequest, MAX_TEARSHEET_BYTES, RealityCheckSection, TearsheetInput, render_html,
    run_historical_backtest, suggested_file_name,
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
