//! The append-only Parquet write path.
//!
//! One append groups its bars by `(venue, symbol, timeframe, year, month)`,
//! writes one ZSTD Parquet part per partition to a temporary file, `fsync`s it,
//! and only then publishes it under a unique `part-<pid>-<seq>.parquet` name.
//! Published parts are never overwritten, so a retry appends rather than
//! rewrites a partition; duplicate rows are removed by reads instead.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use arrow::array::{ArrayRef, Int64Array, StringArray, UInt32Array};
use arrow::datatypes::SchemaRef;
use arrow::record_batch::RecordBatch;
use jiff::tz::TimeZone;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;

use crate::types::Bar;

use super::schema::{TICKER_SEGMENT, history_schema, sanitize_symbol, timeframe_wire, venue_wire};
use super::{BarSource, HistoryError, HistoryStore, io_error};

/// How many part names [`reserve_part_path`] tries before giving up.
const PART_NAME_ATTEMPTS: u64 = 64;

/// How many times [`publish_part`] retries a rename held up on Windows.
const RENAME_ATTEMPTS: u32 = 5;

/// Delay between rename attempts while another process holds the destination.
const RENAME_BACKOFF: Duration = Duration::from_millis(20);

/// Process-wide sequence that keeps part file names unique.
static PART_SEQUENCE: AtomicU64 = AtomicU64::new(0);

impl HistoryStore {
    /// Appends `bars` and returns the number of rows written.
    ///
    /// Bars are grouped into `(venue, symbol, timeframe, year, month)`
    /// partitions from `open_time` in UTC. Directories are created here, one
    /// temporary Parquet file per partition is written, and each is renamed to
    /// its final `part-<id>.parquet` name. Duplicate rows across appends are
    /// kept on disk and removed by reads.
    ///
    /// # Errors
    ///
    /// Returns [`HistoryError::InvalidQuery`] for an unusable symbol,
    /// [`HistoryError::InvalidPath`] for an empty root, and
    /// [`HistoryError::Io`] / [`HistoryError::Parquet`] when a directory, part,
    /// or batch cannot be written.
    pub fn append(&self, bars: &[Bar]) -> Result<usize, HistoryError> {
        self.append_from(BarSource::Venue, bars)
    }

    /// [`append`](Self::append) for bars that came from `source`.
    ///
    /// # Errors
    ///
    /// Those of [`append`](Self::append).
    pub fn append_from(&self, source: BarSource, bars: &[Bar]) -> Result<usize, HistoryError> {
        if bars.is_empty() {
            return Ok(0);
        }
        self.checked_root()?;

        let mut partitions: BTreeMap<PartitionKey, Vec<&Bar>> = BTreeMap::new();
        for bar in bars {
            partitions
                .entry(PartitionKey::for_bar(bar)?)
                .or_default()
                .push(bar);
        }

        let mut written = 0;
        for (key, mut rows) in partitions {
            rows.sort_by_key(|bar| {
                (
                    bar.open_time.as_millisecond(),
                    bar.received_at.as_millisecond(),
                )
            });
            let directory = self.partition_dir(source, &key);
            fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
            written += write_partition(&directory, &rows)?;
        }
        Ok(written)
    }

    /// The hive directory for one partition.
    fn partition_dir(&self, source: BarSource, key: &PartitionKey) -> PathBuf {
        let root = match source {
            BarSource::Venue => self.root.clone(),
            BarSource::Ticker => self.root.join(TICKER_SEGMENT),
        };
        root.join(format!("venue={}", key.venue))
            .join(format!("symbol={}", key.symbol))
            .join(format!("timeframe={}", key.timeframe))
            .join(format!("year={:04}", key.year))
            .join(format!("month={:02}", key.month))
    }
}

/// One hive partition address.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PartitionKey {
    /// Venue wire name, for example `HYPERLIQUID`.
    venue: String,
    /// Sanitized symbol, safe as one path segment.
    symbol: String,
    /// Timeframe wire name, for example `1h`.
    timeframe: String,
    /// UTC year of the bar open.
    year: i16,
    /// UTC month of the bar open, `1..=12`.
    month: i8,
}

impl PartitionKey {
    /// Derives the partition from a bar's venue, symbol, timeframe, and open
    /// time in UTC.
    fn for_bar(bar: &Bar) -> Result<Self, HistoryError> {
        let local = bar.open_time.to_zoned(TimeZone::UTC);
        Ok(Self {
            venue: venue_wire(bar.venue)?,
            symbol: sanitize_symbol(&bar.symbol)?,
            timeframe: timeframe_wire(bar.timeframe)?,
            year: local.year(),
            month: local.month(),
        })
    }
}

/// Builds the one `RecordBatch` a partition part holds.
fn record_batch(schema: &SchemaRef, bars: &[&Bar]) -> Result<RecordBatch, HistoryError> {
    let mut symbols = Vec::with_capacity(bars.len());
    let mut venues = Vec::with_capacity(bars.len());
    let mut timeframes = Vec::with_capacity(bars.len());
    let mut open_times = Vec::with_capacity(bars.len());
    let mut opens = Vec::with_capacity(bars.len());
    let mut highs = Vec::with_capacity(bars.len());
    let mut lows = Vec::with_capacity(bars.len());
    let mut closes = Vec::with_capacity(bars.len());
    let mut volumes = Vec::with_capacity(bars.len());
    let mut trades = Vec::with_capacity(bars.len());
    let mut received = Vec::with_capacity(bars.len());

    for bar in bars {
        symbols.push(bar.symbol.clone());
        venues.push(venue_wire(bar.venue)?);
        timeframes.push(timeframe_wire(bar.timeframe)?);
        open_times.push(bar.open_time.as_millisecond());
        opens.push(bar.open.to_string());
        highs.push(bar.high.to_string());
        lows.push(bar.low.to_string());
        closes.push(bar.close.to_string());
        volumes.push(bar.volume.to_string());
        trades.push(bar.trades);
        received.push(bar.received_at.as_millisecond());
    }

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
    RecordBatch::try_new(Arc::clone(schema), columns).map_err(HistoryError::from)
}

/// Writes one partition part: temp file first, `fsync`, then an atomic rename.
///
/// The writer is closed before the rename because Windows refuses to rename a
/// file that is still open. The codec is ZSTD: the workspace enables the
/// `parquet` crate's `zstd` feature, so no dependency change is needed.
fn write_partition(directory: &Path, bars: &[&Bar]) -> Result<usize, HistoryError> {
    let schema = history_schema();
    let batch = record_batch(&schema, bars)?;
    let (temporary, part) = reserve_part_path(directory)?;

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| io_error(&temporary, error))?;
    let writer = match ArrowWriter::try_new(file, schema, Some(writer_properties())) {
        Ok(writer) => writer,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(HistoryError::from(error));
        }
    };
    let file = match write_and_close(writer, &batch) {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
    };
    if let Err(error) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(io_error(&temporary, error));
    }
    // Close the handle before publishing: a rename of an open file fails on
    // Windows, and the data is already on disk after `sync_all`.
    drop(file);
    if let Err(error) = publish_part(&temporary, &part) {
        let _ = fs::remove_file(&temporary);
        return Err(io_error(&part, error));
    }
    Ok(bars.len())
}

/// The Parquet writer properties for every part.
///
/// ZSTD with the crate default level keeps parts small while staying lossless;
/// the exact decimal strings round-trip bit for bit.
pub(super) fn writer_properties() -> WriterProperties {
    WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::default()))
        .build()
}

/// Writes the batch and finalizes the Parquet footer, returning the file.
pub(super) fn write_and_close(
    mut writer: ArrowWriter<File>,
    batch: &RecordBatch,
) -> Result<File, HistoryError> {
    writer.write(batch)?;
    // `into_inner` flushes the row group, writes the footer, and hands back the
    // file so the caller can `sync_all` it before the rename.
    Ok(writer.into_inner()?)
}

/// Publishes `temporary` as `part`, tolerating the Windows replace semantics.
///
/// On Unix a rename replaces an existing destination atomically. On Windows the
/// same call can fail while `OneDrive` or an antivirus scanner briefly holds the
/// destination, so the rename is retried; if the destination still exists it is
/// removed and the rename is retried once more, mirroring the theme and preset
/// writers. A part name is reserved only when it is absent, and names include
/// the process id, so a file at the reserved name can only be a stale leftover
/// from an interrupted run.
pub(super) fn publish_part(temporary: &Path, part: &Path) -> io::Result<()> {
    let mut last_error = match fs::rename(temporary, part) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    for _ in 0..RENAME_ATTEMPTS {
        if part.exists() {
            match fs::remove_file(part) {
                Ok(()) => {}
                Err(error) => {
                    last_error = error;
                    std::thread::sleep(RENAME_BACKOFF);
                    continue;
                }
            }
        }
        match fs::rename(temporary, part) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = error;
                std::thread::sleep(RENAME_BACKOFF);
            }
        }
    }
    Err(last_error)
}

/// Reserves a unique part name and its temporary sibling.
///
/// The process-wide sequence makes collisions within one process impossible;
/// the existence checks make a collision with a leftover file harmless. An
/// existing part file is never reused.
fn reserve_part_path(directory: &Path) -> Result<(PathBuf, PathBuf), HistoryError> {
    let pid = std::process::id();
    for _ in 0..PART_NAME_ATTEMPTS {
        let sequence = PART_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("part-{pid}-{sequence:012}.parquet");
        let part = directory.join(&name);
        if part.exists() {
            continue;
        }
        let temporary = directory.join(format!(".{name}.tmp"));
        if temporary.exists() {
            continue;
        }
        return Ok((temporary, part));
    }
    Err(HistoryError::InvalidPath {
        reason: format!(
            "could not reserve a unique part file name in {}",
            directory.display()
        ),
    })
}
