//! `mirrored` makes a longer price series from a frozen dataset (`V-06`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_testkit::{DatasetFixtures, mirrored};

#[test]
fn a_mirrored_series_continues_without_a_jump_or_a_gap() {
    let bars = DatasetFixtures::new().load("btc_1h").unwrap().candles;
    let long = mirrored(&bars, 10_000);
    let hour = bars[1].time.duration_since(bars[0].time);
    assert_eq!(hour.as_hours(), 1);

    assert_eq!(long.len(), 10_000);
    assert_eq!(
        long[..bars.len()],
        bars[..],
        "it starts as the dataset itself"
    );
    for (index, pair) in long.windows(2).enumerate() {
        assert_eq!(
            pair[1].time.duration_since(pair[0].time),
            hour,
            "bar {index}"
        );
    }
    // Where two copies meet, the next bar opens where the last one closed.
    for seam in [3_000, 6_000, 9_000] {
        assert_eq!(long[seam].open, long[seam - 1].close, "bar {seam}");
        assert_eq!(long[seam].high, long[seam - 1].high, "bar {seam}");
        assert_eq!(long[seam].low, long[seam - 1].low, "bar {seam}");
    }
    assert_eq!(long, mirrored(&bars, 10_000), "it is the same every time");
}

#[test]
fn a_mirrored_series_can_be_shorter_than_the_dataset() {
    let bars = DatasetFixtures::new().load("btc_1h").unwrap().candles;
    assert_eq!(mirrored(&bars, 50), bars[..50]);
}

#[test]
fn a_series_without_an_interval_gives_nothing() {
    let bars = DatasetFixtures::new().load("btc_1h").unwrap().candles;
    assert!(mirrored(&bars[..1], 50).is_empty());
    assert!(mirrored(&[], 50).is_empty());
}
