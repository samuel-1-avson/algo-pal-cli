//! Boundary smoke test: exact candles convert to the numeric indicator view.

use ap_indicators::CandleView;
use ap_testkit::DatasetFixtures;

#[test]
fn frozen_dataset_converts_to_candle_views() -> Result<(), Box<dyn std::error::Error>> {
    let dataset = DatasetFixtures::new().load("btc_1h")?;
    let views = CandleView::series(&dataset.candles);

    assert_eq!(views.len(), dataset.count);
    assert!(views.iter().all(|view| view.close.is_finite()));
    assert!(views.iter().all(|view| view.volume.is_finite()));
    assert!(views[0].close > 0.0);
    Ok(())
}
