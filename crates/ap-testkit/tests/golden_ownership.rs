//! The golden folder holds the files of two producers (audit F04).
//!
//! `npm run fixtures:check` proves the content of the web files. The content of
//! the four Rust files is proved by `research_cpcv` and `research_reality_check`
//! in `ap-backtest`. These tests prove that no file falls between the two.

#![allow(clippy::expect_used)]

use ap_testkit::{FixtureProducer, GOLDEN_FILE_COUNT, GoldenFixtures};

#[test]
fn every_golden_file_has_exactly_one_owner() {
    let fixtures = GoldenFixtures::new();
    assert_eq!(
        fixtures.ownership_problems().expect("golden folder reads"),
        Vec::<String>::new()
    );
}

#[test]
fn each_producer_lists_its_complete_set() {
    let manifest = GoldenFixtures::new().manifest().expect("manifest loads");
    assert_eq!(
        manifest.files(FixtureProducer::WebReference).len(),
        GOLDEN_FILE_COUNT
    );
    // A fifth file needs a test that recomputes it before it belongs here.
    assert_eq!(
        manifest.files(FixtureProducer::RustV2),
        [
            "research/btc_1h__cpcv.json",
            "research/btc_1h__reality_check.json",
            "research/spy_1h__cpcv.json",
            "research/spy_1h__reality_check.json",
        ]
    );
}

#[test]
fn the_parity_loader_lists_the_web_files_only() {
    let fixtures = GoldenFixtures::new();
    let manifest = fixtures.manifest().expect("manifest loads");
    let mut listed: Vec<_> = manifest
        .files(FixtureProducer::WebReference)
        .iter()
        .map(|file| fixtures.root().join(file))
        .collect();
    listed.sort();
    assert_eq!(fixtures.all_files().expect("golden folder reads"), listed);
}
