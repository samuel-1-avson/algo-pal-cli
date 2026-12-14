//! `algopal daemon logs`: the newest lines of the daemon's log (AP-011).
//!
//! A daemon writes one file a day into the configured log directory
//! (`algopal config path`), see `ap_config::logging`. The command reads those
//! files and nothing else, so it also works when the daemon is gone, which is when
//! its log matters most. Daemons of several ledgers that share a log directory
//! share the files; the line `daemon started` names the ledger.
//!
//! Secrets were masked when the lines were written. A log can hold text from a
//! venue, so control characters are taken out before a line reaches the terminal.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ap_config::AppPaths;
use ap_config::logging::log_files;
use serde_json::json;

use crate::cli::DaemonLogsArgs;
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::ledger::path_text;

/// How often `--follow` looks for new lines.
const PAUSE: Duration = Duration::from_millis(500);

/// Run `daemon logs`.
///
/// # Errors
///
/// Returns a [`CliError`] when the options do not fit together or a log file
/// cannot be read.
pub fn logs(args: &DaemonLogsArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    if args.lines == 0 {
        return Err(CliError::validation("lines", "must be at least 1"));
    }
    if args.follow && out.is_json() {
        return Err(CliError::validation(
            "follow",
            "prints lines as they come and has no JSON form; leave out --json or --follow",
        ));
    }
    let directory = AppPaths::discover()?.log_dir;
    let unreadable = |error: std::io::Error| {
        CliError::new(
            ErrorKind::Config,
            format!("the log in {}: {error}", path_text(&directory)),
        )
    };
    let files = log_files(&directory).map_err(unreadable)?;
    let (mut lines, newest) = newest_lines(&files, args.lines).map_err(unreadable)?;
    if !args.follow
        && let Some(rest) = newest.as_ref().and_then(DayLog::unfinished)
    {
        lines.push(rest);
        lines.drain(..lines.len().saturating_sub(args.lines));
    }
    if files.is_empty() {
        out.text(&format!(
            "no log in {}: no daemon has run with this configuration",
            path_text(&directory)
        ))?;
    }
    for line in &lines {
        out.text(line)?;
    }
    if args.follow {
        follow(&directory, newest, out).map_err(unreadable)?;
    }
    Ok(Dispatched::done(json!({
        "directory": path_text(&directory),
        "files": files.iter().map(|file| path_text(file)).collect::<Vec<String>>(),
        "lines": lines,
    })))
}

/// The newest `count` whole lines of `files`, oldest first, and the newest file,
/// read to its end.
fn newest_lines(files: &[PathBuf], count: usize) -> std::io::Result<(Vec<String>, Option<DayLog>)> {
    let mut newest = None;
    let mut lines = VecDeque::new();
    for file in files.iter().rev() {
        let room = count - lines.len();
        if room == 0 {
            break;
        }
        let mut day = DayLog::open(file)?;
        let mut tail = VecDeque::new();
        day.read(|line| {
            if tail.len() == room {
                tail.pop_front();
            }
            tail.push_back(line);
            Ok(())
        })?;
        while let Some(line) = tail.pop_back() {
            lines.push_front(line);
        }
        newest.get_or_insert(day);
    }
    Ok((lines.into(), newest))
}

/// Prints new lines until the program is stopped or nobody reads them any more.
fn follow(directory: &Path, mut day: Option<DayLog>, out: &mut Output) -> std::io::Result<()> {
    loop {
        // Looked for before the old file is read to its end: the daemon is done
        // with a day once the next one's file exists.
        let next = log_files(directory)?
            .into_iter()
            .find(|file| day.as_ref().is_none_or(|day| *file > day.path));
        if let Some(day) = &mut day {
            day.read(|line| out.text(&line))?;
            if next.is_some()
                && let Some(rest) = day.unfinished()
            {
                out.text(&rest)?;
            }
        }
        if out.is_closed() {
            return Ok(());
        }
        match next {
            Some(next) => day = Some(DayLog::open(&next)?),
            None => std::thread::sleep(PAUSE),
        }
    }
}

/// One day's file, read as far as it has been written.
struct DayLog {
    path: PathBuf,
    file: BufReader<File>,
    /// A line whose end has not been written yet.
    part: Vec<u8>,
}

impl DayLog {
    fn open(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            file: BufReader::new(File::open(path)?),
            part: Vec::new(),
        })
    }

    /// Hands on every whole line that was written since the last call.
    fn read(&mut self, mut each: impl FnMut(String) -> std::io::Result<()>) -> std::io::Result<()> {
        loop {
            self.file.read_until(b'\n', &mut self.part)?;
            if self.part.last() != Some(&b'\n') {
                return Ok(());
            }
            each(printable(&self.part))?;
            self.part.clear();
        }
    }

    /// The line at the end that has no end.
    fn unfinished(&self) -> Option<String> {
        (!self.part.is_empty()).then(|| printable(&self.part))
    }
}

/// A line as text that a terminal shows and does not act on.
fn printable(line: &[u8]) -> String {
    String::from_utf8_lossy(line)
        .trim_end_matches(['\r', '\n'])
        .chars()
        .map(|character| {
            if character.is_control() && character != '\t' {
                ' '
            } else {
                character
            }
        })
        .collect()
}
