//! Integration tests for the partitioned Parquet history store.
//!
//! Every test owns a unique directory under the system temp directory and
//! removes it on drop. No test touches the network.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Price, Qty};
use ap_data::history::{
    BarSource, HistoryError, HistoryQuery, HistoryStore, MAX_BACKFILL_PAGES, PageEnd, SqlLimits,
    backfill_paged,
};
use ap_data::{
    BackfillRequest, Bar, BookSnapshot, Capabilities, Capability, DataError, MarketDataSource,
    MarketEvent, timeframe_millis,
};
use arrow::array::{Array, ArrayRef, Int64Array, StringArray, UInt32Array};
use arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use arrow::record_batch::RecordBatch;
use async_trait::async_trait;
use jiff::{SignedDuration, Timestamp};
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::{Compression, ZstdLevel};
use tokio::sync::{mpsc, watch};

/// `2026-01-01T00:00:00Z` in Unix milliseconds.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temp directory that removes itself when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ap-data-history-{}-{unique}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp directory is creatable");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("test instant is representable")
}

fn price(text: &str) -> Price {
    Price::try_from(text).expect("test price is valid")
}

fn qty(text: &str) -> Qty {
    Qty::try_from(text).expect("test quantity is valid")
}

fn bar(
    symbol: &str,
    venue: ProviderId,
    timeframe: Timeframe,
    open_ms: i64,
    prices: [&str; 4],
    volume: &str,
    trades: Option<u32>,
) -> Bar {
    Bar {
        symbol: symbol.to_owned(),
        venue,
        timeframe,
        open_time: instant(open_ms),
        open: price(prices[0]),
        high: price(prices[1]),
        low: price(prices[2]),
        close: price(prices[3]),
        volume: qty(volume),
        trades,
        received_at: instant(open_ms + timeframe_millis(timeframe).min(HOUR_MS)),
    }
}

/// Six hourly `BTC/USD` Hyperliquid bars starting at `OPEN_MS`.
fn hourly_bars() -> Vec<Bar> {
    (0..6)
        .map(|hour| {
            bar(
                "BTC/USD",
                ProviderId::Hyperliquid,
                Timeframe::H1,
                OPEN_MS + hour * HOUR_MS,
                ["60000", "60200", "59800", "60100"],
                "10",
                Some(3),
            )
        })
        .collect()
}

fn query(start_ms: i64, end_ms: i64) -> HistoryQuery {
    HistoryQuery::new("BTC/USD", Timeframe::H1, instant(start_ms), instant(end_ms))
}

fn parquet_files(directory: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(directory)
        .expect("partition directory exists")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("parquet"))
        })
        .collect();
    files.sort();
    files
}

fn part_directory(store: &HistoryStore, venue: &str, symbol: &str, timeframe: &str) -> PathBuf {
    store
        .root()
        .join(format!("venue={venue}"))
        .join(format!("symbol={symbol}"))
        .join(format!("timeframe={timeframe}"))
        .join("year=2026")
        .join("month=01")
}

#[test]
fn writes_two_sessions_and_reads_back_exact_values_in_order() {
    let temp = TempDir::new("sessions");
    let store = HistoryStore::new(temp.path().join("store"));

    let first_session = vec![
        bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS,
            ["60000.25", "60200.5", "59800.125", "60100.75"],
            "842.4408",
            Some(189),
        ),
        bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS + HOUR_MS,
            ["60100.75", "60300", "60050", "60250.5"],
            "1200.0001",
            Some(240),
        ),
        bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS + 2 * HOUR_MS,
            ["60250.5", "60400.25", "60100", "60300"],
            "0.00000001",
            None,
        ),
    ];
    let second_session = vec![
        bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS + 24 * HOUR_MS,
            ["61000", "61200", "60800", "61100"],
            "99.95",
            Some(7),
        ),
        bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS + 25 * HOUR_MS,
            ["61100", "61300", "60900", "61200"],
            "100",
            Some(8),
        ),
        bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS + 26 * HOUR_MS,
            ["61200", "61400", "61000", "61300"],
            "101.5",
            Some(9),
        ),
    ];

    assert_eq!(store.append(&first_session).expect("first append"), 3);
    assert_eq!(store.append(&second_session).expect("second append"), 3);

    let read = store
        .query(&query(OPEN_MS, OPEN_MS + 27 * HOUR_MS))
        .expect("query succeeds");
    let mut expected = first_session.clone();
    expected.extend(second_session.clone());
    assert_eq!(read, expected, "bars round-trip exactly and stay ordered");

    assert_eq!(read[0].open, price("60000.25"));
    assert_eq!(read[0].high, price("60200.5"));
    assert_eq!(read[0].low, price("59800.125"));
    assert_eq!(read[0].close, price("60100.75"));
    assert_eq!(read[0].volume, qty("842.4408"));
    assert_eq!(read[0].trades, Some(189));
    assert_eq!(read[2].volume, qty("0.00000001"));
    assert_eq!(read[2].trades, None);
    assert_eq!(
        store
            .count(&query(OPEN_MS, OPEN_MS + 27 * HOUR_MS))
            .expect("count succeeds"),
        6
    );
}

#[test]
fn creates_the_partitioned_layout_only_on_append() {
    let temp = TempDir::new("layout");
    let root = temp.path().join("store");
    let store = HistoryStore::new(&root);
    assert!(!root.exists(), "new() must not create anything");

    store.append(&hourly_bars()).expect("append");

    let directory = part_directory(&store, "HYPERLIQUID", "BTC%2FUSD", "1h");
    assert!(directory.is_dir(), "hive partition directory exists");

    let parts = parquet_files(&directory);
    assert_eq!(parts.len(), 1, "one part per partition per append");
    let name = parts[0]
        .file_name()
        .and_then(|name| name.to_str())
        .expect("part name is UTF-8");
    assert!(name.starts_with("part-"), "part is named part-<id>: {name}");
    assert!(name.ends_with(".parquet"));

    let leftovers: Vec<PathBuf> = fs::read_dir(&directory)
        .expect("directory readable")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp file survives the rename");
}

#[test]
fn appending_twice_keeps_rows_on_disk_and_deduplicates_reads() {
    let temp = TempDir::new("dedupe");
    let store = HistoryStore::new(temp.path().join("store"));
    let bars = hourly_bars();

    store.append(&bars).expect("first append");
    store.append(&bars).expect("second append");

    let directory = part_directory(&store, "HYPERLIQUID", "BTC%2FUSD", "1h");
    assert_eq!(
        parquet_files(&directory).len(),
        2,
        "each append writes a part"
    );

    let read = store
        .query(&query(OPEN_MS, OPEN_MS + 6 * HOUR_MS))
        .expect("query succeeds");
    assert_eq!(read.len(), bars.len(), "duplicate rows are read once");
    assert_eq!(read, bars);
    assert_eq!(
        store
            .count(&query(OPEN_MS, OPEN_MS + 6 * HOUR_MS))
            .expect("count succeeds"),
        6,
        "count deduplicates like query"
    );
}

#[test]
fn filters_by_venue_timeframe_range_and_limit() {
    let temp = TempDir::new("filters");
    let store = HistoryStore::new(temp.path().join("store"));

    let mut bars = Vec::new();
    for hour in 0..4 {
        bars.push(bar(
            "BTC/USD",
            ProviderId::Hyperliquid,
            Timeframe::H1,
            OPEN_MS + hour * HOUR_MS,
            ["60000", "60100", "59900", "60050"],
            "5",
            Some(1),
        ));
        bars.push(bar(
            "BTC/USD",
            ProviderId::Kraken,
            Timeframe::H1,
            OPEN_MS + hour * HOUR_MS,
            ["60001", "60101", "59901", "60051"],
            "6",
            Some(2),
        ));
    }
    bars.push(bar(
        "BTC/USD",
        ProviderId::Hyperliquid,
        Timeframe::M15,
        OPEN_MS,
        ["60000", "60050", "59950", "60025"],
        "1.25",
        None,
    ));
    store.append(&bars).expect("append mixed bars");

    let venue = query(OPEN_MS + HOUR_MS, OPEN_MS + 3 * HOUR_MS).with_venue(ProviderId::Hyperliquid);
    let read = store.query(&venue).expect("venue query");
    assert_eq!(read.len(), 2);
    assert!(read.iter().all(|bar| bar.venue == ProviderId::Hyperliquid));
    assert_eq!(read[0].open_time, instant(OPEN_MS + HOUR_MS));
    assert_eq!(read[1].open_time, instant(OPEN_MS + 2 * HOUR_MS));

    let both_venues = store
        .query(&query(OPEN_MS, OPEN_MS + 4 * HOUR_MS))
        .expect("all venues");
    assert_eq!(both_venues.len(), 8);

    let limited = store
        .query(&query(OPEN_MS, OPEN_MS + 4 * HOUR_MS).with_limit(3))
        .expect("limited query");
    assert_eq!(limited.len(), 3);
    assert_eq!(limited[0].open_time, instant(OPEN_MS));
    assert_eq!(limited[2].open_time, instant(OPEN_MS + HOUR_MS));

    let minute = store
        .query(&HistoryQuery::new(
            "BTC/USD",
            Timeframe::M15,
            instant(OPEN_MS),
            instant(OPEN_MS + 4 * HOUR_MS),
        ))
        .expect("timeframe query");
    assert_eq!(minute.len(), 1);
    assert_eq!(minute[0].timeframe, Timeframe::M15);

    let empty_limit = store
        .query(&query(OPEN_MS, OPEN_MS + 4 * HOUR_MS).with_limit(0))
        .expect("zero limit is valid");
    assert!(empty_limit.is_empty());
}

#[test]
fn empty_store_and_missing_root_return_no_bars() {
    let temp = TempDir::new("empty");
    let missing = HistoryStore::new(temp.path().join("missing"));
    let empty_query = query(OPEN_MS, OPEN_MS + HOUR_MS);
    assert!(
        missing
            .query(&empty_query)
            .expect("missing root is empty")
            .is_empty()
    );
    assert_eq!(missing.count(&empty_query).expect("missing root count"), 0);

    let existing = HistoryStore::new(temp.path());
    assert!(
        existing
            .query(&empty_query)
            .expect("empty root is empty")
            .is_empty()
    );
    assert_eq!(existing.count(&empty_query).expect("empty count"), 0);
}

#[test]
fn rejects_malformed_queries_and_unsafe_symbols() {
    let temp = TempDir::new("queries");
    let store = HistoryStore::new(temp.path().join("store"));

    let reversed = store.query(&query(OPEN_MS + HOUR_MS, OPEN_MS));
    assert!(matches!(
        reversed,
        Err(HistoryError::InvalidQuery { field: "range", .. })
    ));

    let zero_width = store.query(&query(OPEN_MS, OPEN_MS));
    assert!(matches!(
        zero_width,
        Err(HistoryError::InvalidQuery { field: "range", .. })
    ));

    let blank = store.query(&HistoryQuery::new(
        "   ",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + HOUR_MS),
    ));
    assert!(matches!(
        blank,
        Err(HistoryError::InvalidQuery {
            field: "symbol",
            ..
        })
    ));

    let traversal = store.query(&HistoryQuery::new(
        "../escape",
        Timeframe::H1,
        instant(OPEN_MS),
        instant(OPEN_MS + HOUR_MS),
    ));
    assert!(matches!(
        traversal,
        Err(HistoryError::InvalidQuery {
            field: "symbol",
            ..
        })
    ));

    let write_traversal = store.append(&[bar(
        "../escape",
        ProviderId::Hyperliquid,
        Timeframe::H1,
        OPEN_MS,
        ["1", "2", "0.5", "1.5"],
        "1",
        None,
    )]);
    assert!(matches!(
        write_traversal,
        Err(HistoryError::InvalidQuery {
            field: "symbol",
            ..
        })
    ));
    assert!(!temp.path().join("store").exists(), "nothing was written");

    let empty_root = HistoryStore::new("");
    assert!(matches!(
        empty_root.append(&hourly_bars()),
        Err(HistoryError::InvalidPath { .. })
    ));
}

#[test]
fn special_symbols_map_to_safe_partition_paths_without_collisions() {
    let temp = TempDir::new("symbols");
    let store = HistoryStore::new(temp.path().join("store"));
    let bars = vec![
        bar(
            "^GSPC",
            ProviderId::YahooFinance,
            Timeframe::H1,
            OPEN_MS,
            ["5000", "5050", "4980", "5030"],
            "1",
            None,
        ),
        bar(
            "EUR/USD",
            ProviderId::EcbFrankfurter,
            Timeframe::H1,
            OPEN_MS,
            ["1.10", "1.11", "1.09", "1.105"],
            "2",
            None,
        ),
        bar(
            "BTC-USD",
            ProviderId::Kraken,
            Timeframe::H1,
            OPEN_MS,
            ["60000", "60100", "59900", "60050"],
            "3",
            None,
        ),
        bar(
            "A=B:C D",
            ProviderId::Kraken,
            Timeframe::H1,
            OPEN_MS,
            ["10", "11", "9", "10.5"],
            "4",
            None,
        ),
    ];

    store.append(&bars).expect("append special symbols");

    assert!(
        part_directory(&store, "YAHOO_FINANCE", "%5EGSPC", "1h").is_dir(),
        "^GSPC is percent-encoded"
    );
    assert!(
        part_directory(&store, "ECB_FRANKFURTER", "EUR%2FUSD", "1h").is_dir(),
        "the slash does not nest a directory"
    );
    assert!(
        part_directory(&store, "KRAKEN", "BTC-USD", "1h").is_dir(),
        "a dash stays verbatim"
    );
    assert!(
        part_directory(&store, "KRAKEN", "A%3DB%3AC%20D", "1h").is_dir(),
        "equals, colon, and space are percent-encoded"
    );
    assert!(
        !store
            .root()
            .join("venue=ECB_FRANKFURTER")
            .join("symbol=EUR")
            .exists(),
        "EUR/USD must not split into two directories"
    );

    for expected in &bars {
        let read = store
            .query(
                &HistoryQuery::new(
                    expected.symbol.clone(),
                    Timeframe::H1,
                    instant(OPEN_MS),
                    instant(OPEN_MS + HOUR_MS),
                )
                .with_venue(expected.venue),
            )
            .expect("symbol query");
        assert_eq!(read, vec![expected.clone()]);
    }
}

#[test]
fn a_malformed_stored_row_surfaces_as_a_typed_error() {
    let temp = TempDir::new("malformed-row");
    let store = HistoryStore::new(temp.path().join("store"));
    write_corrupt_part(&part_directory(&store, "KRAKEN", "BTC%2FUSD", "1h"));

    let error = store
        .query(&query(OPEN_MS, OPEN_MS + HOUR_MS))
        .expect_err("a bad price must not be skipped");
    assert!(matches!(
        error,
        HistoryError::MalformedRow { field: "close", .. }
    ));
}

#[test]
fn the_parquet_schema_never_stores_money_as_floating_point() {
    let temp = TempDir::new("schema");
    let store = HistoryStore::new(temp.path().join("store"));
    store.append(&hourly_bars()).expect("append");

    let directory = part_directory(&store, "HYPERLIQUID", "BTC%2FUSD", "1h");
    let parts = parquet_files(&directory);
    let file = File::open(&parts[0]).expect("part opens");
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).expect("parquet builder");
    let schema = builder.schema();

    for field in schema.fields() {
        assert!(
            !matches!(
                field.data_type(),
                DataType::Float16 | DataType::Float32 | DataType::Float64
            ),
            "{} must not be a float",
            field.name()
        );
    }
    for column in ["open", "high", "low", "close", "volume"] {
        assert_eq!(
            schema
                .field_with_name(column)
                .expect("column exists")
                .data_type(),
            &DataType::Utf8,
            "{column} is an exact decimal string"
        );
    }
    assert_eq!(
        schema
            .field_with_name("open_time_ms")
            .expect("column exists")
            .data_type(),
        &DataType::Int64
    );
    assert_eq!(
        schema
            .field_with_name("trades")
            .expect("column exists")
            .data_type(),
        &DataType::UInt32
    );
}

#[test]
fn written_parts_are_zstd_compressed_and_round_trip_bit_for_bit() {
    let temp = TempDir::new("compression");
    let store = HistoryStore::new(temp.path().join("store"));
    let bars = hourly_bars();
    store.append(&bars).expect("append");

    let directory = part_directory(&store, "HYPERLIQUID", "BTC%2FUSD", "1h");
    let parts = parquet_files(&directory);
    assert_eq!(parts.len(), 1);
    let file = File::open(&parts[0]).expect("part opens");
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).expect("parquet builder");

    let metadata = builder.metadata();
    assert!(metadata.num_row_groups() > 0, "the part holds a row group");
    for row_group in 0..metadata.num_row_groups() {
        let group = metadata.row_group(row_group);
        for column in 0..group.num_columns() {
            assert_eq!(
                group.column(column).compression(),
                Compression::ZSTD(ZstdLevel::default()),
                "column {column} must be ZSTD compressed"
            );
        }
    }

    let schema = Arc::clone(builder.schema());
    let reader = builder.build().expect("parquet reader");
    let mut batches = Vec::new();
    for batch in reader {
        batches.push(batch.expect("batch reads"));
    }
    assert_eq!(batches.len(), 1, "one row group yields one batch");
    let actual = &batches[0];
    let expected = stored_batch(&schema, &bars);

    assert_eq!(actual.num_rows(), bars.len());
    for column in 0..actual.num_columns() {
        assert_eq!(
            actual.column(column).to_data(),
            expected.column(column).to_data(),
            "column {} does not round-trip bit for bit",
            schema.field(column).name()
        );
    }
}

/// The batch a part should hold for `bars`, built with the part's own schema.
fn stored_batch(schema: &SchemaRef, bars: &[Bar]) -> RecordBatch {
    let symbols: Vec<String> = bars.iter().map(|bar| bar.symbol.clone()).collect();
    let venues: Vec<String> = bars.iter().map(|_| "HYPERLIQUID".to_owned()).collect();
    let timeframes: Vec<String> = bars.iter().map(|_| "1h".to_owned()).collect();
    let open_times: Vec<i64> = bars
        .iter()
        .map(|bar| bar.open_time.as_millisecond())
        .collect();
    let opens: Vec<String> = bars.iter().map(|bar| bar.open.to_string()).collect();
    let highs: Vec<String> = bars.iter().map(|bar| bar.high.to_string()).collect();
    let lows: Vec<String> = bars.iter().map(|bar| bar.low.to_string()).collect();
    let closes: Vec<String> = bars.iter().map(|bar| bar.close.to_string()).collect();
    let volumes: Vec<String> = bars.iter().map(|bar| bar.volume.to_string()).collect();
    let trades: Vec<Option<u32>> = bars.iter().map(|bar| bar.trades).collect();
    let received: Vec<i64> = bars
        .iter()
        .map(|bar| bar.received_at.as_millisecond())
        .collect();

    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(symbols)),
        Arc::new(StringArray::from(venues)),
        Arc::new(StringArray::from(timeframes)),
        Arc::new(Int64Array::from(open_times)),
        Arc::new(StringArray::from(opens)),
        Arc::new(StringArray::from(highs)),
        Arc::new(StringArray::from(lows)),
        Arc::new(StringArray::from(closes)),
        Arc::new(StringArray::from(volumes)),
        Arc::new(UInt32Array::from(trades)),
        Arc::new(Int64Array::from(received)),
    ];
    RecordBatch::try_new(Arc::clone(schema), columns).expect("expected batch matches the schema")
}

#[tokio::test]
async fn paged_backfill_requests_three_pages_and_merges_them() {
    let source = RecordingSource::new(hourly_bars(), true);
    let bars = backfill_paged(
        &source,
        request_for(OPEN_MS, OPEN_MS + 6 * HOUR_MS),
        SignedDuration::from_secs(2 * 3_600),
        Duration::ZERO,
    )
    .await
    .expect("paged backfill succeeds");

    let calls = source.calls();
    assert_eq!(calls.len(), 3, "six hours at two hours per page");
    assert_eq!(calls[0], (OPEN_MS, OPEN_MS + 2 * HOUR_MS));
    assert_eq!(calls[1], (OPEN_MS + 2 * HOUR_MS, OPEN_MS + 4 * HOUR_MS));
    assert_eq!(calls[2], (OPEN_MS + 4 * HOUR_MS, OPEN_MS + 6 * HOUR_MS));
    assert!(
        calls.iter().all(|(_, end)| *end <= OPEN_MS + 6 * HOUR_MS),
        "no page reaches past the requested end"
    );

    assert_eq!(bars.len(), 6, "overlapping page rows are deduplicated");
    for pair in bars.windows(2) {
        assert!(pair[0].open_time < pair[1].open_time, "bars are sorted");
    }
    assert_eq!(bars[0].open_time, instant(OPEN_MS));
    assert_eq!(
        bars[5].open_time,
        instant(OPEN_MS + 5 * HOUR_MS),
        "the bar at `end` is excluded"
    );
}

#[tokio::test]
async fn paged_backfill_sleeps_between_pages_only() {
    let source = RecordingSource::new(hourly_bars(), false);
    let spacing = Duration::from_millis(15);

    let started = Instant::now();
    let bars = backfill_paged(
        &source,
        request_for(OPEN_MS, OPEN_MS + 6 * HOUR_MS),
        SignedDuration::from_secs(2 * 3_600),
        spacing,
    )
    .await
    .expect("paged backfill succeeds");
    let elapsed = started.elapsed();

    assert_eq!(source.calls().len(), 3);
    assert_eq!(bars.len(), 6);
    assert!(
        elapsed >= spacing * 2,
        "two gaps of {spacing:?} must be slept, measured {elapsed:?}"
    );
}

#[tokio::test]
async fn paged_backfill_rejects_bad_pages_before_any_call() {
    let source = RecordingSource::new(hourly_bars(), false);
    let request = || request_for(OPEN_MS, OPEN_MS + 6 * HOUR_MS);

    let zero = backfill_paged(&source, request(), SignedDuration::ZERO, Duration::ZERO).await;
    assert!(matches!(
        zero,
        Err(DataError::InvalidRequest { field: "page", .. })
    ));

    let negative = backfill_paged(
        &source,
        request(),
        SignedDuration::from_secs(-3_600),
        Duration::ZERO,
    )
    .await;
    assert!(matches!(
        negative,
        Err(DataError::InvalidRequest { field: "page", .. })
    ));

    let capped = backfill_paged(
        &source,
        request(),
        SignedDuration::from_secs(1),
        Duration::ZERO,
    )
    .await;
    match capped {
        Err(DataError::InvalidRequest {
            field: "page",
            reason,
        }) => {
            assert!(reason.contains(&MAX_BACKFILL_PAGES.to_string()));
        }
        other => panic!("expected a page-cap error, got {other:?}"),
    }

    assert!(source.calls().is_empty(), "no venue call was attempted");
}

fn request_for(start_ms: i64, end_ms: i64) -> BackfillRequest {
    BackfillRequest::new("BTC/USD", Timeframe::H1, instant(start_ms), instant(end_ms))
}

/// Minimal request/response source that records every backfill window.
#[derive(Debug)]
struct RecordingSource {
    bars: Vec<Bar>,
    calls: Mutex<Vec<(i64, i64)>>,
    overlap: bool,
}

impl RecordingSource {
    fn new(bars: Vec<Bar>, overlap: bool) -> Self {
        Self {
            bars,
            calls: Mutex::new(Vec::new()),
            overlap,
        }
    }

    fn calls(&self) -> Vec<(i64, i64)> {
        self.calls.lock().expect("call log lock").clone()
    }
}

#[async_trait]
impl MarketDataSource for RecordingSource {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            book: false,
            trades: false,
            streaming: false,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    async fn subscribe(
        &self,
        _symbols: &[String],
        _sink: mpsc::Sender<MarketEvent>,
        _shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError> {
        Ok(())
    }

    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        request.validate()?;
        let start = request.start.as_millisecond();
        let end = request.end.as_millisecond();
        self.calls.lock().expect("call log lock").push((start, end));

        let mut bars: Vec<Bar> = self
            .bars
            .iter()
            .filter(|bar| {
                let open = bar.open_time.as_millisecond();
                open >= start && open < end
            })
            .cloned()
            .collect();
        if self.overlap
            && let Some(previous) = self
                .bars
                .iter()
                .find(|bar| bar.open_time.as_millisecond() == start - HOUR_MS)
        {
            bars.insert(0, previous.clone());
        }
        Ok(bars)
    }

    async fn snapshot_book(&self, _symbol: &str, _depth: usize) -> Result<BookSnapshot, DataError> {
        Err(DataError::UnsupportedCapability {
            capability: Capability::Book,
        })
    }
}

/// Writes a part whose `close` column is not a decimal, to prove reads fail
/// loudly instead of dropping the row.
fn write_corrupt_part(directory: &Path) {
    fs::create_dir_all(directory).expect("partition directory");
    let schema = Arc::new(Schema::new(vec![
        Field::new("symbol", DataType::Utf8, false),
        Field::new("venue", DataType::Utf8, false),
        Field::new("timeframe", DataType::Utf8, false),
        Field::new("open_time_ms", DataType::Int64, false),
        Field::new("open", DataType::Utf8, false),
        Field::new("high", DataType::Utf8, false),
        Field::new("low", DataType::Utf8, false),
        Field::new("close", DataType::Utf8, false),
        Field::new("volume", DataType::Utf8, false),
        Field::new("trades", DataType::UInt32, true),
        Field::new("received_at_ms", DataType::Int64, false),
    ]));
    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(vec!["BTC/USD"])),
        Arc::new(StringArray::from(vec!["KRAKEN"])),
        Arc::new(StringArray::from(vec!["1h"])),
        Arc::new(Int64Array::from(vec![OPEN_MS])),
        Arc::new(StringArray::from(vec!["60000"])),
        Arc::new(StringArray::from(vec!["60100"])),
        Arc::new(StringArray::from(vec!["59900"])),
        Arc::new(StringArray::from(vec!["not-a-decimal"])),
        Arc::new(StringArray::from(vec!["1.5"])),
        Arc::new(UInt32Array::from(vec![Some(1)])),
        Arc::new(Int64Array::from(vec![OPEN_MS + HOUR_MS])),
    ];
    let batch = RecordBatch::try_new(Arc::clone(&schema), columns).expect("corrupt batch");
    let file = File::create(directory.join("part-corrupt.parquet")).expect("corrupt part");
    let mut writer = ArrowWriter::try_new(file, schema, None).expect("corrupt writer");
    writer.write(&batch).expect("corrupt write");
    writer.close().expect("corrupt close");
}

// --- F11: the series a chart or a backtest is made from ------------------------

/// One hourly bar that closed at `close`, received `late_ms` after it ended.
fn received(venue: ProviderId, hour: i64, close: &str, late_ms: i64) -> Bar {
    let mut bar = bar(
        "BTC/USD",
        venue,
        Timeframe::H1,
        OPEN_MS + hour * HOUR_MS,
        ["60000", "70000", "50000", close],
        "10",
        Some(3),
    );
    bar.received_at = instant(OPEN_MS + (hour + 1) * HOUR_MS + late_ms);
    bar
}

#[test]
fn a_series_comes_from_coinbase_then_from_the_first_provider() {
    let temp = TempDir::new("series-venue");
    let store = HistoryStore::new(temp.path().join("store"));
    let window = query(OPEN_MS, OPEN_MS + 2 * HOUR_MS);
    for (venue, expected) in [
        (ProviderId::Kraken, ProviderId::Kraken),
        (ProviderId::Hyperliquid, ProviderId::Hyperliquid),
        (ProviderId::Coinbase, ProviderId::Coinbase),
    ] {
        store
            .append(&[received(venue, 0, "60100", 0)])
            .expect("append");
        let series = store.series(&window).expect("series").expect("bars");
        assert_eq!(series.venue, expected);
        assert_eq!(series.bars, [received(expected, 0, "60100", 0)]);
    }

    let named = window.with_venue(ProviderId::Kraken);
    let series = store.series(&named).expect("series").expect("bars");
    assert_eq!(series.venue, ProviderId::Kraken, "a named venue is kept");
    assert_eq!(series.bars.len(), 1);
}

#[test]
fn a_series_applies_its_limit_after_venue_copies_and_forming_bars() {
    let temp = TempDir::new("series-limit");
    let store = HistoryStore::new(temp.path().join("store"));
    for hour in 0..5 {
        store
            .append(&[
                received(ProviderId::Hyperliquid, hour, "61000", 0),
                received(ProviderId::Coinbase, hour, "60100", 0),
            ])
            .expect("append");
    }
    // Two corrections of hour 1; the newest is written first.
    for (close, late_ms) in [("60103", 9_000), ("60102", 5_000)] {
        store
            .append(&[received(ProviderId::Coinbase, 1, close, late_ms)])
            .expect("append");
    }
    let expected: Vec<Bar> = (0..5)
        .map(|hour| match hour {
            1 => received(ProviderId::Coinbase, 1, "60103", 9_000),
            _ => received(ProviderId::Coinbase, hour, "60100", 0),
        })
        .collect();

    // Hour 4 is still forming when this window ends.
    let window = query(OPEN_MS, OPEN_MS + 5 * HOUR_MS - 1);
    for (limit, bars) in [
        (None, 4),
        (Some(1), 1),
        (Some(3), 3),
        (Some(4), 4),
        (Some(9), 4),
    ] {
        let window = HistoryQuery {
            limit,
            ..window.clone()
        };
        let series = store.series(&window).expect("series").expect("bars");
        assert_eq!(series.bars, expected[..bars], "limit {limit:?}");
    }
    let closed = query(OPEN_MS, OPEN_MS + 5 * HOUR_MS);
    let series = store.series(&closed).expect("series").expect("bars");
    assert_eq!(series.bars, expected, "it closes exactly at the end");
}

#[test]
fn a_window_without_a_closed_bar_has_no_series() {
    let temp = TempDir::new("series-empty");
    let window = query(OPEN_MS, OPEN_MS + HOUR_MS / 2);
    let missing = HistoryStore::new(temp.path().join("missing"));
    assert_eq!(missing.series(&window).expect("missing root"), None);

    let store = HistoryStore::new(temp.path().join("store"));
    store.append(&hourly_bars()).expect("append");
    assert_eq!(store.series(&window).expect("only a forming bar"), None);
    let named = window.with_venue(ProviderId::Hyperliquid);
    assert_eq!(store.series(&named).expect("only a forming bar"), None);
    let reversed = store.series(&query(OPEN_MS + HOUR_MS, OPEN_MS));
    assert!(matches!(
        reversed,
        Err(HistoryError::InvalidQuery { field: "range", .. })
    ));
}

#[test]
fn a_series_prefers_the_venue_bar_to_one_folded_from_quotes() {
    let temp = TempDir::new("series-quoted");
    let store = HistoryStore::new(temp.path().join("store"));
    store.append(&[venue_minute(0)]).expect("append");
    // Received later than the bar it stands in for, and still not used.
    let mut late = quoted_minute(0);
    late.received_at = instant(OPEN_MS + HOUR_MS);
    store
        .append_from(BarSource::Ticker, &[late, quoted_minute(1)])
        .expect("append");

    let research = store.series(&minutes(0, 2)).expect("series").expect("bars");
    assert_eq!(research.bars, [venue_minute(0)]);
    let chart = minutes(0, 2).with_ticker_built();
    let chart = store.series(&chart).expect("series").expect("bars");
    assert_eq!(chart.bars, [venue_minute(0), quoted_minute(1)]);
}

// --- M-02: one page of a series, with a bound on the work -----------------------

/// The page of `window` that begins at `end`, as its venue and the closes of its bars.
fn page(
    store: &HistoryStore,
    window: &HistoryQuery,
    end: PageEnd,
) -> Option<(ProviderId, Vec<String>)> {
    let page = store.page(window, end).expect("page")?;
    let closes = page.bars.iter().map(|bar| bar.close.to_string()).collect();
    Some((page.venue, closes))
}

#[test]
fn a_page_begins_at_either_end_of_a_series() {
    let temp = TempDir::new("page");
    let store = HistoryStore::new(temp.path().join("store"));
    // Kraken is up to date. Coinbase, which a series prefers, stopped after two hours.
    for (venue, hour, close, late_ms) in [
        (ProviderId::Kraken, 0, "60100", 0),
        (ProviderId::Kraken, 1, "60101", 0),
        (ProviderId::Kraken, 2, "60102", 0),
        (ProviderId::Kraken, 3, "60133", 5_000),
        (ProviderId::Kraken, 3, "60103", 0),
        (ProviderId::Kraken, 4, "60104", 0),
        (ProviderId::Coinbase, 0, "61000", 0),
        (ProviderId::Coinbase, 1, "61001", 0),
    ] {
        store
            .append(&[received(venue, hour, close, late_ms)])
            .expect("append");
    }

    // Hour 4 is still forming when this window ends.
    let window = query(OPEN_MS, OPEN_MS + 5 * HOUR_MS - 1);
    for limit in [1, 2, 3, 9] {
        let window = window.clone().with_limit(limit);
        for window in [window.clone(), window.with_venue(ProviderId::Kraken)] {
            let page = store.page(&window, PageEnd::Oldest).expect("page");
            assert_eq!(page, store.series(&window).expect("series"), "{window:?}");
        }
    }

    let closes = |closes: &[&str]| closes.iter().map(|it| (*it).to_owned()).collect();
    let newest = |window: HistoryQuery| page(&store, &window, PageEnd::Newest);
    assert_eq!(
        newest(window.clone().with_limit(2)),
        Some((ProviderId::Kraken, closes(&["60102", "60133"]))),
        "from the venue that has the newest bar, oldest first"
    );
    assert_eq!(
        newest(window.clone().with_venue(ProviderId::Coinbase)),
        Some((ProviderId::Coinbase, closes(&["61000", "61001"]))),
        "a named venue is kept"
    );
    let both = query(OPEN_MS, OPEN_MS + 2 * HOUR_MS);
    assert_eq!(
        newest(both.with_limit(1)),
        Some((ProviderId::Coinbase, closes(&["61001"]))),
        "with the same newest bar, the venue that a series prefers"
    );
    assert_eq!(newest(window.with_venue(ProviderId::YahooFinance)), None);
    assert_eq!(newest(query(OPEN_MS - HOUR_MS, OPEN_MS)), None);
    let missing = HistoryStore::new(temp.path().join("missing"));
    assert_eq!(page(&missing, &query(0, OPEN_MS), PageEnd::Newest), None);
}

/// A long history has thousands of files, and a page needs those of one series.
#[test]
fn a_page_reads_the_files_of_its_own_series() {
    let temp = TempDir::new("page-files");
    let root = temp.path().join("store");
    let store = HistoryStore::new(&root);
    store.append(&hourly_bars()).expect("append");
    for other in [
        "venue=KRAKEN/symbol=ETH%2FUSD/timeframe=1h/year=2026/month=01",
        "venue=HYPERLIQUID/symbol=BTC%2FUSD/timeframe=1m/year=2026/month=01",
        "source=TICKER/venue=HYPERLIQUID/symbol=BTC%2FUSD/timeframe=1h/year=2026/month=01",
    ] {
        let folder = root.join(other);
        fs::create_dir_all(&folder).expect("partition directory");
        fs::write(folder.join("part-broken.parquet"), "not a table").expect("broken part");
    }
    let window = query(OPEN_MS, OPEN_MS + 9 * HOUR_MS);
    assert!(store.series(&window).is_err(), "the broken files are found");
    for end in [PageEnd::Oldest, PageEnd::Newest] {
        let (venue, closes) = page(&store, &window, end).expect("bars");
        assert_eq!((venue, closes.len()), (ProviderId::Hyperliquid, 6));
    }
    let named = window.with_venue(ProviderId::Kraken);
    assert_eq!(page(&store, &named, PageEnd::Newest), None);

    // A broken file of the series itself is not passed over in silence.
    let own = root.join("venue=KRAKEN/symbol=BTC%2FUSD/timeframe=1h/year=2026/month=01");
    write_corrupt_part(&own);
    assert!(store.page(&named, PageEnd::Newest).is_err());
}

/// A page costs what the months of its bars cost, however long the history is.
#[test]
fn a_page_reads_only_the_months_that_it_needs() {
    let temp = TempDir::new("page-months");
    let root = temp.path().join("store");
    let store = HistoryStore::new(&root);
    // Two bars in January and two in February, between two months that cannot be read.
    for (hour, close) in [(0, "60001"), (1, "60002"), (800, "60003"), (801, "60004")] {
        store
            .append(&[received(ProviderId::Kraken, hour, close, 0)])
            .expect("append");
    }
    let series = root.join("venue=KRAKEN/symbol=BTC%2FUSD/timeframe=1h");
    for month in ["year=2025/month=12", "year=2026/month=03"] {
        let folder = series.join(month);
        fs::create_dir_all(&folder).expect("partition directory");
        fs::write(folder.join("part-broken.parquet"), "not a table").expect("broken part");
    }

    let from_december = query(OPEN_MS - 100 * HOUR_MS, OPEN_MS + 1_400 * HOUR_MS);
    let to_march = query(OPEN_MS, OPEN_MS + 1_500 * HOUR_MS);
    let between = query(OPEN_MS, OPEN_MS + 1_400 * HOUR_MS);
    for (window, end, limit, expected) in [
        (&from_december, PageEnd::Newest, Some(1), 3..4),
        (&from_december, PageEnd::Newest, Some(3), 1..4),
        (&from_december, PageEnd::Newest, Some(4), 0..4),
        (&to_march, PageEnd::Oldest, Some(1), 0..1),
        (&to_march, PageEnd::Oldest, Some(3), 0..3),
        (&to_march, PageEnd::Oldest, Some(4), 0..4),
        (&between, PageEnd::Oldest, None, 0..4),
        (&between, PageEnd::Newest, None, 0..4),
    ] {
        let window = HistoryQuery {
            limit,
            ..window.clone()
        };
        let (venue, closes) = page(&store, &window, end).expect("bars");
        assert_eq!(venue, ProviderId::Kraken);
        assert_eq!(
            closes,
            ["60001", "60002", "60003", "60004"][expected],
            "{end:?} {limit:?}"
        );
    }
    // A month that is needed and cannot be read is an error, not a shorter page.
    for (window, end) in [
        (from_december, PageEnd::Newest),
        (to_march, PageEnd::Oldest),
    ] {
        assert!(store.page(&window.with_limit(5), end).is_err(), "{end:?}");
    }
}

#[test]
fn a_page_keeps_to_the_limits_of_its_store() {
    let temp = TempDir::new("page-limits");
    let store = HistoryStore::new(temp.path().join("store"));
    store.append(&hourly_bars()).expect("append");
    let window = query(OPEN_MS, OPEN_MS + 9 * HOUR_MS);
    // `DuckDB` refuses to run with no thread, so this limit has reached it.
    let idle = store.with_sql_limits(SqlLimits {
        threads: 0,
        ..SqlLimits::default()
    });
    assert!(idle.series(&window).expect("series").is_some());
    let refused = idle.page(&window, PageEnd::Oldest);
    assert!(
        matches!(refused, Err(HistoryError::Sql { .. })),
        "{refused:?}"
    );
}

// --- AP-010: bars folded from quotes are not venue history ---------------------

const MINUTE_MS: i64 = 60_000;

/// A minute the tape only saw quotes for: sampled prices, no volume, no trades.
fn quoted_minute(minute: i64) -> Bar {
    bar(
        "BTC/USD",
        ProviderId::Kraken,
        Timeframe::M1,
        OPEN_MS + minute * MINUTE_MS,
        ["60000", "60010", "59990", "60005"],
        "0",
        None,
    )
}

/// The same minute as the venue reports it.
fn venue_minute(minute: i64) -> Bar {
    bar(
        "BTC/USD",
        ProviderId::Kraken,
        Timeframe::M1,
        OPEN_MS + minute * MINUTE_MS,
        ["60001", "60020", "59980", "60007"],
        "12.5",
        Some(40),
    )
}

fn minutes(from: i64, to: i64) -> HistoryQuery {
    HistoryQuery::new(
        "BTC/USD",
        Timeframe::M1,
        instant(OPEN_MS + from * MINUTE_MS),
        instant(OPEN_MS + to * MINUTE_MS),
    )
}

#[test]
fn quoted_bars_already_in_a_venue_partition_are_recognised() {
    let temp = TempDir::new("quoted-legacy");
    let store = HistoryStore::new(temp.path().join("store"));
    // This is how the tape stored them before they had a place of their own.
    let quoted: Vec<Bar> = (3..6).map(quoted_minute).collect();
    store.append(&quoted).expect("append");
    store
        .append(&[venue_minute(0), venue_minute(1)])
        .expect("append");

    let read = store.query(&minutes(0, 6)).expect("query");
    assert_eq!(read, [venue_minute(0), venue_minute(1)]);
    assert_eq!(store.count(&minutes(0, 6)).expect("count"), 2);
    let newest = store
        .newest_opens(ProviderId::Kraken, &["BTC/USD".to_owned()])
        .expect("newest");
    assert_eq!(
        newest[0].open_time,
        instant(OPEN_MS + MINUTE_MS),
        "a download that resumes after a quoted bar never fetches the real one"
    );
}

#[test]
fn a_quiet_venue_minute_is_still_venue_history() {
    let temp = TempDir::new("quiet");
    let store = HistoryStore::new(temp.path().join("store"));
    // No trades, and the venue says so. Yahoo reports no counts and, for a
    // currency, no volume either.
    let mut quiet = venue_minute(0);
    quiet.volume = qty("0");
    quiet.trades = Some(0);
    let mut currency = quoted_minute(1);
    currency.venue = ProviderId::YahooFinance;
    store
        .append(&[quiet.clone(), currency.clone()])
        .expect("append");
    assert_eq!(
        store.query(&minutes(0, 2)).expect("query"),
        [quiet, currency]
    );
}

#[test]
fn a_quoted_bar_fills_a_hole_until_the_venue_bar_arrives() {
    let temp = TempDir::new("quoted-replaced");
    let store = HistoryStore::new(temp.path().join("store"));
    store.append(&[venue_minute(0)]).expect("append");
    store
        .append_from(BarSource::Ticker, &[quoted_minute(1), quoted_minute(2)])
        .expect("append");
    assert!(
        store
            .root()
            .join("source=TICKER")
            .join("venue=KRAKEN")
            .is_dir(),
        "a stand-in never lands in the venue's own partition"
    );

    // Research sees what the venue reported; a chart that asks gets the rest.
    let chart = minutes(0, 3).with_ticker_built();
    assert_eq!(
        store.query(&minutes(0, 3)).expect("query"),
        [venue_minute(0)]
    );
    assert_eq!(
        store.query(&chart).expect("query"),
        [venue_minute(0), quoted_minute(1), quoted_minute(2)]
    );

    // The venue's bar replaces the stand-in, although the stand-in was received
    // later than the bar claims to have been.
    store.append(&[venue_minute(1)]).expect("append");
    let mut late = quoted_minute(1);
    late.received_at = instant(OPEN_MS + HOUR_MS);
    store
        .append_from(BarSource::Ticker, &[late])
        .expect("append");
    assert_eq!(
        store.query(&chart).expect("query"),
        [venue_minute(0), venue_minute(1), quoted_minute(2)]
    );
    assert_eq!(store.count(&chart).expect("count"), 3);

    let table = store
        .query_sql(
            "SELECT source, close_exact FROM candles ORDER BY open_time_ms",
            10,
        )
        .expect("sql");
    let row = |source: &str, close: &str| vec![source.to_owned(), close.to_owned()];
    assert_eq!(
        table.rows,
        [
            row("VENUE", "60007"),
            row("VENUE", "60007"),
            row("TICKER", "60005")
        ]
    );
}
