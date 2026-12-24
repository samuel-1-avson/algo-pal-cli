//! The public documents, checked against the program they describe (audit F15).
//!
//! `docs/COMMANDS.md` is written by this module. What a command does comes from its
//! help text. Its status, its network use and the note come from [`REVIEWED`], so a
//! new command fails these tests until somebody has reviewed it. To write the file
//! again:
//!
//! ```text
//! UPDATE_PUBLIC_DOCS=1 cargo nextest run -p ap-cli public_docs
//! ```
//!
//! The other documents are written by hand. These tests check what can go wrong in
//! them unseen: a command or an option that does not exist, a variable that the
//! program refuses, a server that nobody named, and a link that leads nowhere.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use ap_config::AppConfig;
use ap_config::paths::{ENV_CACHE_DIR, ENV_CONFIG_DIR, ENV_DATA_DIR, ENV_HISTORY_DIR, ENV_LOG_DIR};
use ap_engine::alerts::ALLOWED_WEBHOOK_HOSTS;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, FromArgMatches};

use crate::cli::Cli;
use crate::commands::{
    self, ENV_COINBASE_BASE_URL, ENV_HYPERLIQUID_BASE_URL, ENV_KRAKEN_BASE_URL, EXIT_UNAVAILABLE,
};
use crate::output::{Outcome, Output};

/// The documents that tell people how to use the program.
const DOCUMENTS: [&str; 10] = [
    "README.md",
    "SECURITY.md",
    "CONTRIBUTING.md",
    "docs/README.md",
    "docs/COMMANDS.md",
    "docs/PRIVACY.md",
    "docs/DATA_LICENSING.md",
    "docs/rust-tui/OPERATIONS.md",
    "docs/rust-tui/RELEASING.md",
    "packaging/README.md",
];

/// How far a command can be relied on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    /// Works, and tests cover it.
    Supported,
    /// Works, and tests cover it. The note says what is not proven yet.
    Experimental,
    /// Has a name and a help text, and does nothing yet.
    Planned,
}

/// What a command sends over the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Network {
    /// Nothing. A running daemon is asked on this computer only.
    No,
    /// Asks public venues for prices.
    Market,
    /// The same, unless `--offline` is given.
    MarketUnlessOffline,
    /// The daemon: prices with `--live`, and webhooks when they are switched on.
    Daemon,
    /// The daemon without a feed of its own.
    Webhooks,
    /// Asks a venue for the time with `--online`.
    ClockWithOnline,
}

impl Network {
    const fn words(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Market => "prices",
            Self::MarketUnlessOffline => "prices, unless `--offline`",
            Self::Daemon => "prices with `--live`; webhooks if on",
            Self::Webhooks => "webhooks if on",
            Self::ClockWithOnline => "clock with `--online`",
        }
    }
}

/// One reviewed command.
struct Row {
    /// Its words, such as `daemon run`.
    name: &'static str,
    status: Status,
    network: Network,
    /// Arguments that make it a complete command line.
    arguments: &'static str,
    /// What a user has to know that the help text does not say.
    note: &'static str,
}

const fn row(name: &'static str, network: Network, arguments: &'static str) -> Row {
    Row {
        name,
        status: Status::Supported,
        network,
        arguments,
        note: "",
    }
}

impl Row {
    const fn note(mut self, note: &'static str) -> Self {
        self.note = note;
        self
    }

    const fn experimental(mut self, note: &'static str) -> Self {
        self.status = Status::Experimental;
        self.note = note;
        self
    }

    const fn planned(mut self, note: &'static str) -> Self {
        self.status = Status::Planned;
        self.note = note;
        self
    }
}

const NO_WEEK_YET: &str = "A run of seven days has not been completed yet";
const NEEDS_HISTORY: &str = "Needs stored prices: run `data backfill` first";
const NO_DAEMON: &str = "Run it while no daemon runs";
const WITH_AGENTS: &str = "Comes with the embedded agent";
const WITH_PLUGINS: &str = "Comes with plugins";

/// Every command, in the order of the help text.
const REVIEWED: [Row; 98] = [
    row("tui", Network::MarketUnlessOffline, "").note(
        "`algopal` alone does the same. The app shows a daemon, can stop its trading and can give it paper orders",
    ),
    row("live", Network::Market, "BTC"),
    row("sql", Network::No, "").note("Reads the stored prices only"),
    row("daemon run", Network::Daemon, "").experimental(NO_WEEK_YET),
    row("daemon start", Network::Daemon, "").experimental(NO_WEEK_YET),
    row("daemon stop", Network::No, ""),
    row("daemon status", Network::No, ""),
    row("daemon health", Network::No, ""),
    row("daemon rotate-auth", Network::No, ""),
    row("daemon logs", Network::No, ""),
    row("daemon check", Network::No, "").note("For the task scheduler of the system"),
    row("engine run", Network::Webhooks, "").experimental(NO_WEEK_YET),
    row("engine stop", Network::No, ""),
    row("engine pause", Network::No, ""),
    row("engine resume", Network::No, ""),
    row("engine status", Network::No, ""),
    row("quote", Network::Market, "BTC/USD"),
    row("candles", Network::Market, "BTC/USD"),
    row("book", Network::Market, "BTC/USD"),
    row("tape", Network::Market, ""),
    row(
        "data backfill",
        Network::Market,
        "BTC/USD --from 2026-01-01",
    )
    .note("Add `--provider coinbase` for more than the newest 720 bars"),
    row("data compact", Network::No, ""),
    row("data symbols", Network::No, ""),
    row("data warm", Network::Market, ""),
    row("calendar", Network::No, "--from 2027-01-01 --to 2027-02-01")
        .note("Reads files that you downloaded yourself"),
    row(
        "backtest",
        Network::No,
        "--strategy ema_crossover --symbol BTC/USD --from 2026-01-01",
    )
    .note(NEEDS_HISTORY),
    row("strategy new", Network::No, ""),
    row("strategy validate", Network::No, "strategy.yaml")
        .note("The values under `risk` are checked and have no effect yet"),
    row("strategy list", Network::No, ""),
    row("strategy show", Network::No, "ema_crossover"),
    row("strategy explain", Network::No, "ema_crossover").note(NEEDS_HISTORY),
    row("strategy promote", Network::No, "ema_crossover").note(
        "No bot runs a promoted strategy yet. A draft can be a candidate in a shadow trial: `bots create --shadow draft:<name>`",
    ),
    row("scan", Network::No, "BTC/USD").note(NEEDS_HISTORY),
    row("order preview", Network::No, "BTC buy 0.01").note("Market and limit orders only"),
    row("order confirm", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("order cancel", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("positions", Network::No, ""),
    row("orders", Network::No, ""),
    row("fills", Network::No, ""),
    row("bots list", Network::No, ""),
    row("bots create", Network::No, "alpha"),
    row("bots compare", Network::Market, "").experimental(
        "It cannot know when a bot was paused, and then counts trades that the bot could not make",
    ),
    row("bots info", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("bots start", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV").experimental(NO_WEEK_YET),
    row("bots pause", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("bots resume", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV").experimental(NO_WEEK_YET),
    row("bots stop", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("bots halt", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("bots clear-halt", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("bots logs", Network::No, "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
    row("risk show", Network::No, ""),
    row("risk set", Network::No, "max_open_positions=4"),
    row("paper deposit", Network::No, "500"),
    row("paper withdraw", Network::No, "500"),
    row("paper reset", Network::No, ""),
    row("import web-sqlite", Network::No, "old.sqlite")
        .note("Imported alert rules are off until you enable them"),
    row("ledger compact", Network::No, "").note(NO_DAEMON),
    row("db vacuum", Network::No, "").note(NO_DAEMON),
    row("store migrate", Network::No, "").note(NO_DAEMON),
    row("backup create", Network::No, "--out backup")
        .note("[What a backup leaves out](PRIVACY.md#what-a-backup-leaves-out)"),
    row("backup restore", Network::No, "--from backup"),
    row("kill status", Network::No, ""),
    row("kill halt", Network::No, ""),
    row("kill flatten", Network::No, ""),
    row("kill off", Network::No, ""),
    row("mark set", Network::No, "BTC/USD 60000"),
    row("ask", Network::No, "hello").planned(WITH_AGENTS),
    row("agent run", Network::No, "daily-brief").planned(WITH_AGENTS),
    row("agent approvals", Network::No, "").planned(WITH_AGENTS),
    row("agent approve", Network::No, "x").planned(WITH_AGENTS),
    row("mcp serve", Network::No, "--client x").experimental(
        "Its tools only read. The program that starts it can pass on what it reads, also your paper account: see [PRIVACY.md](PRIVACY.md)",
    ),
    row("mcp clients list", Network::No, ""),
    row("mcp clients grant", Network::No, "x"),
    row("mcp clients revoke", Network::No, "x"),
    row("plugin search", Network::No, "x").planned(WITH_PLUGINS),
    row("plugin install", Network::No, "x").planned(WITH_PLUGINS),
    row("plugin list", Network::No, "").planned(WITH_PLUGINS),
    row("plugin inspect", Network::No, "x").planned(WITH_PLUGINS),
    row("plugin remove", Network::No, "x").planned(WITH_PLUGINS),
    row("audit tail", Network::No, ""),
    row("audit verify", Network::No, ""),
    row("audit export", Network::No, "").note("Needs the secret `audit_signing_key`"),
    row("config path", Network::No, ""),
    row("config edit", Network::No, "")
        .planned("No date. `config path` prints where the file is; edit it yourself"),
    row("config validate", Network::No, ""),
    row("secrets set", Network::No, "name"),
    row("secrets get", Network::No, "name"),
    row("secrets delete", Network::No, "name"),
    row("secrets list", Network::No, ""),
    row("doctor", Network::ClockWithOnline, "")
        .note("Exits `0` also when a check fails: read the last line, or `ok` with `--json`"),
    row("alerts list", Network::No, ""),
    row("alerts add", Network::No, "BTC/USD price_above 65000")
        .note("A running daemon checks the rules"),
    row("alerts enable", Network::No, "x"),
    row("alerts disable", Network::No, "x"),
    row("alerts remove", Network::No, "x"),
    row("alerts events", Network::No, ""),
    row("tour", Network::MarketUnlessOffline, ""),
    row("completions", Network::No, "bash"),
];

const HEAD: &str = "\
# Commands: what works today

This file is generated from the help texts and a reviewed list. Do not edit it:
`crates/ap-cli/src/public_docs.rs` says how to write it again, and the tests fail
when it is out of date. The help of a command (`--help` behind it) has its options.

- **Everything is paper trading.** No command sends an order to an exchange.
- **Checked on Windows 11 only.** The automatic checks for Linux and macOS are set
  up and have not run yet.
- **Network** says what a command sends or asks for outside your computer.
  [PRIVACY.md](PRIVACY.md) names the servers and the switches.
";

const TAIL: &str = "
## Options that this build refuses

| Option | Answer |
| --- | --- |
| `--mode testnet`, `--mode live` | Refused in front of every command: this build trades on paper only |
| `--provider yahoo` | Refused: the source is unofficial and not compiled into this build |
| `order preview` with `--type stop` | Refused: this command takes market and limit orders |
| `mcp serve` with `--http` | Refused: the server speaks over the standard input and output only |

## MCP tools and plugin kinds

A host that you let in can use these tools. Each asks the running daemon, only reads,
and changes nothing.

| Tool | What it gives | Arguments |
| --- | --- | --- |
";

const END: &str = "
The [implementation plan](rust-tui/PATH_TO_9_IMPLEMENTATION_PLAN_V2.md) has the one list of
the 21 planned tools (section 9.1), and of the six planned kinds of plugin (section 9.5),
of which none exists yet.
";

/// The part of the file for each status.
const SECTIONS: [(Status, &str, &str); 3] = [
    (
        Status::Supported,
        "Supported",
        "These work, and tests cover them.",
    ),
    (
        Status::Experimental,
        "Experimental",
        "These work, and tests cover them. The note says what is not proven yet.",
    ),
    (
        Status::Planned,
        "Planned",
        "These have a name and a help text, and do nothing. They say so and exit with `69`.",
    ),
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A file of the repository, with `\n` at the end of every line.
fn read(path: &str) -> String {
    fs::read_to_string(repository().join(path))
        .unwrap_or_else(|error| panic!("{path}: {error}"))
        .replace("\r\n", "\n")
}

/// Every command that has no commands of its own, with its help text.
fn leaves() -> Vec<(String, String)> {
    fn walk(command: &clap::Command, prefix: &str, found: &mut Vec<(String, String)>) {
        for child in command
            .get_subcommands()
            .filter(|child| !child.is_hide_set())
        {
            let name = format!("{prefix}{}", child.get_name());
            if child.has_subcommands() {
                walk(child, &format!("{name} "), found);
            } else {
                let about = child.get_about().map(ToString::to_string);
                found.push((name, about.unwrap_or_default()));
            }
        }
    }
    let mut found = Vec::new();
    walk(&Cli::command(), "", &mut found);
    found
}

/// `docs/COMMANDS.md` as it should be.
fn command_matrix() -> String {
    let mut text = HEAD.to_owned();
    let leaves = leaves();
    for (status, heading, words) in SECTIONS {
        write!(
            text,
            "\n## {heading}\n\n{words}\n\n| Command | What it does | Network | Note |\n| --- | --- | --- | --- |\n"
        )
        .unwrap();
        for row in REVIEWED.iter().filter(|row| row.status == status) {
            let about = leaves
                .iter()
                .find(|(name, _)| name == row.name)
                .map_or("", |(_, about)| about.as_str());
            let line = format!(
                "| `{}` | {about} | {} | {} |",
                row.name,
                row.network.words(),
                row.note
            );
            writeln!(text, "{}", line.replace("  ", " ")).unwrap();
        }
    }
    text += TAIL;
    for tool in ap_mcp::catalog() {
        let arguments: Vec<String> = tool
            .arguments
            .iter()
            .map(|name| format!("`{name}`"))
            .collect();
        let arguments = if arguments.is_empty() {
            "none".to_owned()
        } else {
            arguments.join(", ")
        };
        writeln!(text, "| `{}` | {} | {arguments} |", tool.name, tool.title).unwrap();
    }
    text + END
}

/// Splits a command line as a shell would: at spaces, not within quotation marks,
/// and up to a comment.
fn words(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for character in line.chars() {
        match character {
            '"' => quoted = !quoted,
            ' ' if !quoted => found.push(std::mem::take(&mut word)),
            other => word.push(other),
        }
    }
    found.push(word);
    found.retain(|word| !word.is_empty());
    if let Some(comment) = found.iter().position(|word| word.starts_with('#')) {
        found.truncate(comment);
    }
    found
}

/// Reads `line` as the program would.
fn parse(line: &str) -> Result<(String, Cli), clap::Error> {
    let matches = Cli::command().try_get_matches_from(words(line))?;
    let name = crate::command_path(&matches);
    Cli::from_arg_matches(&matches).map(|cli| (name, cli))
}

/// The command lines of a document, with their line numbers. Those in a block have
/// to be complete; within a sentence a command may lack its arguments.
fn command_lines(text: &str) -> Vec<(usize, bool, String)> {
    let mut found = Vec::new();
    let mut block = false;
    for (index, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            block = !block;
            continue;
        }
        let parts: Vec<&str> = if block {
            vec![line.trim()]
        } else {
            line.split('`').skip(1).step_by(2).collect()
        };
        for part in parts {
            let part = part.replace("cargo run -p ap-cli -- ", "algopal ");
            if part.starts_with("algopal ") {
                found.push((index + 1, block, part));
            }
        }
    }
    found
}

/// Whether an unfinished command in a sentence still names something real.
fn is_only_unfinished(error: &clap::Error) -> bool {
    match error.kind() {
        ErrorKind::MissingRequiredArgument
        | ErrorKind::MissingSubcommand
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => true,
        // A placeholder where the program takes one of a few words.
        ErrorKind::InvalidValue => matches!(
            error.get(ContextKind::InvalidValue),
            Some(ContextValue::String(value)) if value.starts_with('<')
        ),
        _ => false,
    }
}

/// The names in `text` that begin with `ALGOPAL_`.
fn variables(text: &str) -> BTreeSet<&str> {
    let part_of_name = |character: char| {
        character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
    };
    text.match_indices("ALGOPAL_")
        .map(|(start, _)| {
            let rest = &text[start..];
            &rest[..rest
                .find(|character| !part_of_name(character))
                .unwrap_or(rest.len())]
        })
        .collect()
}

/// Whether the program knows this variable. It refuses to start with any other.
fn is_known_variable(name: &str) -> bool {
    let fixed = [
        ENV_CONFIG_DIR,
        ENV_DATA_DIR,
        ENV_CACHE_DIR,
        ENV_LOG_DIR,
        ENV_HISTORY_DIR,
        ENV_KRAKEN_BASE_URL,
        ENV_HYPERLIQUID_BASE_URL,
        ENV_COINBASE_BASE_URL,
    ];
    if name == "ALGOPAL_" || name.starts_with("ALGOPAL_SECRET_") || fixed.contains(&name) {
        return true;
    }
    let settings = serde_json::to_value(AppConfig::default()).unwrap();
    let pointer = name["ALGOPAL_".len()..]
        .to_ascii_lowercase()
        .replace("__", "/");
    settings.pointer(&format!("/{pointer}")).is_some()
}

/// Every Rust file below `directory`.
fn rust_files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// The lines of a source file that end up in the program: no comments, and nothing
/// from the test module on, which is always the last one.
fn program_lines(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let end = (0..lines.len())
        .find(|index| {
            lines[*index] == "#[cfg(test)]"
                && lines[index + 1..]
                    .iter()
                    .find(|line| !line.starts_with("#["))
                    .is_some_and(|line| line.contains("mod ") && line.ends_with('{'))
        })
        .unwrap_or(lines.len());
    lines[..end]
        .iter()
        .copied()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect()
}

/// Every server that the program has the name of.
fn servers() -> BTreeSet<String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(repository().join("crates")).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() {
            rust_files(&source, &mut files);
        }
    }
    let mut found: BTreeSet<String> = ALLOWED_WEBHOOK_HOSTS.map(str::to_owned).into();
    for file in files {
        // `daemon_tests.rs` and this file have no part in the program.
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with("tests.rs") || name == "public_docs.rs" {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        for line in program_lines(&text) {
            for (start, scheme) in line.match_indices("://") {
                let host: String = line[start + scheme.len()..]
                    .chars()
                    .take_while(|character| {
                        character.is_ascii_alphanumeric() || ".-".contains(*character)
                    })
                    .collect();
                if host.contains('.') && host != "127.0.0.1" {
                    found.insert(host);
                }
            }
        }
    }
    found
}

/// The servers in the tables below `heading`, down to the next heading.
fn servers_named_below(heading: &str, text: &str) -> BTreeSet<String> {
    text.lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter_map(|line| line.strip_prefix("| `")?.split_once('`'))
        .map(|(host, _)| host.to_owned())
        .collect()
}

/// The links of `document` that lead nowhere. Addresses on the web are not tried.
fn broken_links(document: &str, text: &str) -> Vec<String> {
    let folder = repository().join(document);
    let folder = folder.parent().unwrap();
    let mut wrong = Vec::new();
    for (start, _) in text.match_indices("](") {
        let target = text[start + 2..].split(')').next().unwrap_or_default();
        if target.contains("://") {
            continue;
        }
        let (path, anchor) = target.split_once('#').unwrap_or((target, ""));
        let found = if path.is_empty() {
            Some(text.to_owned())
        } else if anchor.is_empty() {
            folder.join(path).exists().then(String::new)
        } else {
            fs::read_to_string(folder.join(path)).ok()
        };
        let leads_somewhere = found.is_some_and(|text| {
            anchor.is_empty()
                || text
                    .lines()
                    .filter(|line| line.starts_with('#'))
                    .any(|line| anchor_of(line) == anchor)
        });
        if !leads_somewhere {
            wrong.push(format!("{document}: {target}"));
        }
    }
    wrong
}

/// The anchor that GitHub gives to a heading.
fn anchor_of(heading: &str) -> String {
    heading
        .trim_start_matches('#')
        .trim()
        .to_lowercase()
        .chars()
        .filter(|character| character.is_alphanumeric() || " -_".contains(*character))
        .map(|character| if character == ' ' { '-' } else { character })
        .collect()
}

#[test]
fn every_command_has_been_reviewed() {
    let names: Vec<String> = leaves().into_iter().map(|(name, _)| name).collect();
    let reviewed: Vec<&str> = REVIEWED.iter().map(|row| row.name).collect();
    assert_eq!(names, reviewed);
}

#[test]
fn every_reviewed_command_line_is_the_command_it_stands_for() {
    for row in &REVIEWED {
        let line = format!("algopal {} {}", row.name, row.arguments);
        let (name, _) = parse(&line).unwrap_or_else(|error| panic!("{line}: {error}"));
        assert_eq!(name, row.name, "{line}");
    }
}

#[tokio::test]
async fn a_planned_command_does_nothing_and_names_no_phase_that_is_over() {
    for row in REVIEWED.iter().filter(|row| row.status == Status::Planned) {
        let (_, cli) = parse(&format!("algopal {} {}", row.name, row.arguments)).unwrap();
        let mut out = Output::new(false, Box::new(std::io::sink()));
        let command = cli.command.unwrap();
        let dispatched = commands::dispatch(&command, &mut out).await.unwrap();
        assert_eq!(dispatched.exit, EXIT_UNAVAILABLE, "{}", row.name);
        let Outcome::Stub { phase } = dispatched.outcome else {
            panic!("{} is not only planned", row.name);
        };
        assert!(
            phase.is_none_or(|phase| phase > crate::PHASE),
            "{} says {phase:?}",
            row.name
        );
    }
}

#[test]
fn the_help_text_says_which_commands_are_only_planned() {
    let leaves = leaves();
    let wrong: Vec<&str> = REVIEWED
        .iter()
        .filter(|row| {
            let about = &leaves.iter().find(|(name, _)| name == row.name).unwrap().1;
            about.ends_with("(planned, not in this build)") != (row.status == Status::Planned)
        })
        .map(|row| row.name)
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn the_command_matrix_is_up_to_date() {
    let path = repository().join("docs/COMMANDS.md");
    let wanted = command_matrix();
    if std::env::var_os("UPDATE_PUBLIC_DOCS").is_some() {
        fs::write(&path, &wanted).unwrap();
    }
    let present = fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        present == wanted,
        "docs/COMMANDS.md is out of date; run the tests once with UPDATE_PUBLIC_DOCS=1"
    );
}

#[test]
fn the_documents_name_only_commands_and_options_that_exist() {
    let mut wrong = Vec::new();
    for document in DOCUMENTS {
        for (line, block, command) in command_lines(&read(document)) {
            if let Err(error) = parse(&command) {
                let shown = matches!(
                    error.kind(),
                    ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
                );
                if !shown && (block || !is_only_unfinished(&error)) {
                    let reason = error.to_string();
                    let reason = reason.lines().next().unwrap_or_default();
                    wrong.push(format!("{document}:{line}: {command}\n    {reason}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn the_documents_name_only_variables_that_the_program_accepts() {
    let mut wrong = Vec::new();
    for document in DOCUMENTS {
        let text = read(document);
        let unknown = variables(&text)
            .into_iter()
            .filter(|name| !is_known_variable(name));
        wrong.extend(unknown.map(|name| format!("{document}: {name}")));
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn the_links_in_the_documents_lead_somewhere() {
    let wrong: Vec<String> = DOCUMENTS
        .iter()
        .flat_map(|document| broken_links(document, &read(document)))
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn the_privacy_document_names_every_server_and_no_other() {
    let text = read("docs/PRIVACY.md");
    assert_eq!(
        servers_named_below("## Where Algo Pal connects", &text),
        servers(),
        "left: docs/PRIVACY.md, right: the program"
    );
}

#[test]
fn no_analytics_or_crash_reporting_package_is_built_in() {
    let lock = read("Cargo.lock");
    let packages: Vec<&str> = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
        .collect();
    assert!(
        packages.contains(&"ap-cli"),
        "Cargo.lock was not understood"
    );
    for vendor in [
        "sentry",
        "opentelemetry",
        "posthog",
        "segment",
        "mixpanel",
        "amplitude",
        "bugsnag",
        "rollbar",
        "datadog",
        "honeycomb",
    ] {
        let found = packages.iter().find(|name| name.starts_with(vendor));
        assert_eq!(found, None, "docs/PRIVACY.md says that there is none");
    }
}

/// The checks above are worth nothing when they cannot see a mistake.
#[test]
fn a_mistake_in_a_document_is_found() {
    let text = "Use `algopal risk set` or `algopal teleport`.\n```bash\nalgopal quote\nalgopal kill halt --reason \"a b\"  # stop\n```\n";
    let found: Vec<(usize, bool, bool)> = command_lines(text)
        .into_iter()
        .map(|(line, block, command)| {
            let fine = parse(&command)
                .err()
                .is_none_or(|error| !block && is_only_unfinished(&error));
            (line, block, fine)
        })
        .collect();
    assert_eq!(
        found,
        [
            (1, false, true),
            (1, false, false),
            (3, true, false),
            (4, true, true)
        ]
    );

    assert!(is_known_variable("ALGOPAL_ALERTS__WEBHOOKS_ENABLED"));
    assert!(is_known_variable("ALGOPAL_MODE"));
    assert!(!is_known_variable("ALGOPAL_STORE"));
    assert!(!is_known_variable("ALGOPAL_ALERTS__SOUND"));

    let text = "# R3 — One thing\n[a](#r3--one-thing) [b](#r3) [c](SECURITY.md) [d](NO.md) [e](https://a.example)";
    assert_eq!(
        broken_links("README.md", text),
        ["README.md: #r3", "README.md: NO.md"]
    );

    let source = "const A: &str = \"https://a.example\";\n// https://b.example\n#[cfg(test)]\nuse c;\nfn d() {}\n#[cfg(test)]\n#[allow(x)]\nmod tests {\n}\n";
    assert_eq!(program_lines(source).len(), 4);
}
