//! `algopal strategy`: inspect the 14 built-ins and work with DSL v1 files.
//!
//! `list` and `show` read the same registry metadata the backtester uses, so
//! the ids, categories, rule summaries, and default parameters cannot drift
//! from the code that evaluates them. `validate` parses a YAML file with the
//! DSL v1 allowlist — a pure comparison against 39 named predicates and a
//! small numeric grammar, with no code execution. `new` writes a scaffold only
//! when its target does not exist; it never overwrites and never lets the
//! strategy name escape the destination directory.
//!
//! `explain` replays one built-in over the local history store and prints the
//! signal for each bar in the requested window. `promote` moves a validated
//! draft from `<data>/strategies/drafts/<name>.yaml` (or an explicit YAML file)
//! into the active `<data>/strategies/<name>.yaml` namespace. It is a local
//! operator command: the daemon exposes no promotion method, and an MCP
//! `strategy.promote` tool must stay human-approved (M-06).
//!
//! Nothing here opens a socket, touches an order path, or reads a secret.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ap_config::AppPaths;
use ap_core::Clock;
use ap_core::WallClock;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_strategy::{
    IndicatorSnapshot, ParamKind, ParsedYamlStrategy, StrategyDefinition, StrategyId,
    StrategyRegistry, StrategySignal, evaluate_strategy_at_bar, parse_and_validate_yaml_strategy,
};
use jiff::Timestamp;
use serde_json::{Value, json};

use super::backtest::{load_history, missing_history, require_minimum, venue_name};
use super::{canonical_symbol, parse_date, parse_timeframe, timeframe_name};
use crate::cli::{StrategyArgs, StrategyCommand, StrategyExplainArgs, StrategyNewArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::{Outcome, Output};

/// Longest strategy name kept in a scaffold, matching the DSL parser.
const MAX_NAME_LEN: usize = 48;

/// Run a `strategy` subcommand.
///
/// # Errors
///
/// Returns a typed [`CliError`] for an unknown id, an unreadable or invalid
/// YAML file, a missing history sample, or an existing scaffold target.
pub async fn run(args: &StrategyArgs, out: &mut Output) -> Result<Outcome, CliError> {
    match &args.command {
        StrategyCommand::List => list(out),
        StrategyCommand::Show(id) => show(&id.id, out),
        StrategyCommand::Validate(file) => validate(&file.file, out),
        StrategyCommand::New(new) => create(new, out),
        StrategyCommand::Explain(explain_args) => explain(explain_args, out).await,
        StrategyCommand::Promote(target) => promote(&target.id, out),
    }
}

/// `strategy list`: every built-in id with its category and display name.
fn list(out: &mut Output) -> Result<Outcome, CliError> {
    let definitions = StrategyRegistry::definitions();
    out.text(&format!("{:<30} {:<16} NAME", "ID", "CATEGORY"))?;
    for definition in definitions {
        out.text(&format!(
            "{:<30} {:<16} {}",
            definition.id.as_str(),
            definition.category.as_str(),
            definition.name
        ))?;
    }

    let strategies: Vec<Value> = definitions
        .iter()
        .map(|definition| {
            json!({
                "id": definition.id.as_str(),
                "name": definition.name,
                "category": definition.category.as_str(),
                "description": definition.description,
            })
        })
        .collect();

    Ok(Outcome::Done {
        data: json!({
            "count": strategies.len(),
            "strategies": strategies,
        }),
    })
}

/// `strategy show`: full metadata, rules, assumptions, and parameter schema.
fn show(id: &str, out: &mut Output) -> Result<Outcome, CliError> {
    let id = parse_id(id)?;
    let definition = StrategyRegistry::definition(id);
    let params = params_json(definition);
    let defaults = definition.default_params();
    let defaults: Value = defaults
        .iter()
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect::<serde_json::Map<String, Value>>()
        .into();

    out.text(&format!("{} ({})", definition.name, definition.id.as_str()))?;
    out.text(&format!("category: {}", definition.category.as_str()))?;
    out.text(definition.description)?;
    out.text("entry:")?;
    for rule in definition.rules.entry {
        out.text(&format!("  - {rule}"))?;
    }
    out.text("exit:")?;
    for rule in definition.rules.exit {
        out.text(&format!("  - {rule}"))?;
    }
    out.text("parameters:")?;
    for spec in definition.params {
        out.text(&format!(
            "  {:<16} default {:<8} range [{}, {}]  {}",
            spec.name,
            format_param(spec.default),
            format_param(spec.min),
            format_param(spec.max),
            spec.summary
        ))?;
    }

    Ok(Outcome::Done {
        data: json!({
            "id": definition.id.as_str(),
            "name": definition.name,
            "category": definition.category.as_str(),
            "description": definition.description,
            "rules": {
                "entry": definition.rules.entry,
                "exit": definition.rules.exit,
            },
            "assumptions": definition.assumptions,
            "params": params,
            "defaults": defaults,
        }),
    })
}

/// `strategy validate`: parse a DSL v1 YAML file and report every problem.
fn validate(file: &Path, out: &mut Output) -> Result<Outcome, CliError> {
    let source = fs::read_to_string(file).map_err(|error| {
        CliError::validation(
            "file",
            format!("could not read {}: {error}", file.display()),
        )
    })?;
    let parsed = parse_and_validate_yaml_strategy(&source);
    if !parsed.valid {
        return Err(CliError::validation("strategy", parsed.errors.join("; ")));
    }
    let Some(strategy) = parsed.strategy else {
        return Err(CliError::new(
            ErrorKind::Config,
            "the parser reported success without a strategy",
        ));
    };

    out.text(&format!("valid: {}", strategy.name))?;
    for warning in &strategy.warnings {
        out.text(&format!("warning: {warning}"))?;
    }
    out.text(&format!(
        "entry conditions: {}  exit conditions: {}",
        strategy.entry_conditions.len(),
        strategy.exit_conditions.len()
    ))?;

    Ok(Outcome::Done {
        data: strategy_json(file, &strategy),
    })
}

/// `strategy promote`: move a validated draft (or an explicit YAML file) into
/// the active strategy directory.
///
/// A draft is named by `draft:<name>` or by its bare name and lives in
/// `<data>/strategies/drafts/<name>.yaml`. Promoted drafts are removed after the
/// active copy is installed; an explicit file is copied and left where it is.
/// Re-promoting content that is already active is an idempotent no-op, while a
/// different active file with the same name is never overwritten.
#[allow(clippy::too_many_lines)]
fn promote(target: &str, out: &mut Output) -> Result<Outcome, CliError> {
    let paths = AppPaths::discover()?;
    let active_dir = paths.data_dir.join("strategies");
    let drafts_dir = active_dir.join("drafts");

    let (source, from_draft) = if let Some(raw_name) = target.strip_prefix("draft:") {
        let stem = promote_stem(raw_name)?;
        let source = drafts_dir.join(format!("{stem}.yaml"));
        if !source.is_file() {
            return Err(CliError::validation(
                "strategy",
                format!("draft {stem:?} not found at {}", source.display()),
            ));
        }
        (source, true)
    } else {
        let candidate = Path::new(target);
        if candidate.is_file() {
            (candidate.to_path_buf(), false)
        } else if candidate
            .extension()
            .is_none_or(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
        {
            let draft = draft_file(&drafts_dir, target)?;
            if draft.is_file() {
                (draft, true)
            } else if parse_id(target).is_ok() {
                return Err(CliError::validation(
                    "strategy",
                    format!(
                        "built-in strategy {target:?} is already active; promote a draft YAML file or draft:<name>"
                    ),
                ));
            } else if active_file(&active_dir, target)?.is_file() {
                return Err(CliError::validation(
                    "strategy",
                    format!(
                        "strategy {target:?} is already active; promote a draft YAML file or draft:<name>"
                    ),
                ));
            } else {
                return Err(CliError::validation(
                    "strategy",
                    format!(
                        "{target:?} is not a YAML file, a draft in {}, or a built-in strategy id",
                        drafts_dir.display()
                    ),
                ));
            }
        } else {
            return Err(CliError::validation(
                "strategy",
                format!("{target:?} is not a YAML file or a known draft"),
            ));
        }
    };

    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or_else(|| CliError::validation("strategy", "the YAML file name is not usable"))?;
    let stem = promote_stem(stem)?;
    let source_bytes = fs::read(&source).map_err(|error| {
        CliError::validation(
            "strategy",
            format!("could not read {}: {error}", source.display()),
        )
    })?;
    let source_text = std::str::from_utf8(&source_bytes).map_err(|_| {
        CliError::validation("strategy", format!("{} is not UTF-8", source.display()))
    })?;
    let parsed = parse_and_validate_yaml_strategy(source_text);
    if !parsed.valid {
        return Err(CliError::validation("strategy", parsed.errors.join("; ")));
    }
    let Some(strategy) = parsed.strategy else {
        return Err(CliError::new(
            ErrorKind::Config,
            "the parser reported success without a strategy",
        ));
    };

    fs::create_dir_all(&active_dir).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("cannot create {}: {error}", active_dir.display()),
        )
    })?;
    let destination = active_dir.join(format!("{stem}.yaml"));
    let installed = install_active(&destination, &source_bytes)?;
    if from_draft {
        fs::remove_file(&source).map_err(|error| {
            CliError::new(
                ErrorKind::Config,
                format!(
                    "activated {} but could not remove draft {}: {error}",
                    destination.display(),
                    source.display()
                ),
            )
        })?;
    }

    let changed = installed == InstallOutcome::Written;
    if changed {
        out.text(&format!(
            "promoted {:?} to active strategy {}",
            strategy.name,
            destination.display()
        ))?;
    } else {
        out.text(&format!(
            "{:?} is already active at {}",
            strategy.name,
            destination.display()
        ))?;
    }

    Ok(Outcome::Done {
        data: json!({
            "name": strategy.name,
            "strategy": strategy,
            "from": if from_draft { "draft" } else { "file" },
            "to": "active",
            "source": source.display().to_string(),
            "target": destination.display().to_string(),
            "changed": changed,
            "alreadyActive": !changed,
        }),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallOutcome {
    Written,
    AlreadySame,
}

/// Install active strategy bytes without ever clobbering different content.
fn install_active(destination: &Path, bytes: &[u8]) -> Result<InstallOutcome, CliError> {
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
    {
        Ok(mut file) => {
            if let Err(error) = file.write_all(bytes) {
                let _ = fs::remove_file(destination);
                return Err(CliError::new(
                    ErrorKind::Config,
                    format!("cannot write {}: {error}", destination.display()),
                ));
            }
            Ok(InstallOutcome::Written)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = fs::read(destination).map_err(|read_error| {
                CliError::new(
                    ErrorKind::Config,
                    format!("cannot read {}: {read_error}", destination.display()),
                )
            })?;
            if existing == bytes {
                Ok(InstallOutcome::AlreadySame)
            } else {
                Err(CliError::validation(
                    "target",
                    format!(
                        "{} already exists with different content; refusing to overwrite it",
                        destination.display()
                    ),
                ))
            }
        }
        Err(error) => Err(CliError::new(
            ErrorKind::Config,
            format!("cannot create {}: {error}", destination.display()),
        )),
    }
}

fn draft_file(drafts_dir: &Path, raw: &str) -> Result<PathBuf, CliError> {
    let stem = raw.strip_suffix(".yaml").unwrap_or(raw);
    Ok(drafts_dir.join(format!("{}.yaml", promote_stem(stem)?)))
}

pub(super) fn shadow_strategy(reference: &str) -> Result<ap_engine::ShadowStrategy, CliError> {
    use std::io::Read;

    let Some(raw) = reference.strip_prefix("draft:") else {
        return reference
            .parse()
            .map(ap_engine::ShadowStrategy::BuiltIn)
            .map_err(|error| CliError::validation("shadow", format!("{reference:?}: {error}")));
    };
    let drafts = AppPaths::discover()?
        .data_dir
        .join("strategies")
        .join("drafts");
    let path = draft_file(&drafts, raw)?;
    let invalid = |error: std::io::Error| {
        CliError::validation("shadow", format!("cannot read {reference:?}: {error}"))
    };
    if !fs::symlink_metadata(&path)
        .map_err(invalid)?
        .file_type()
        .is_file()
    {
        return Err(CliError::validation(
            "shadow",
            "a candidate draft must be a regular YAML file",
        ));
    }
    let limit = ap_strategy::dsl::MAX_YAML_BYTES;
    let mut source = String::new();
    fs::File::open(path)
        .map_err(invalid)?
        .take(limit as u64 + 1)
        .read_to_string(&mut source)
        .map_err(invalid)?;
    if source.len() > limit {
        return Err(CliError::validation(
            "shadow",
            format!("candidate draft exceeds {limit} bytes"),
        ));
    }
    let stem = promote_stem(raw.strip_suffix(".yaml").unwrap_or(raw))?;
    Ok(ap_engine::ShadowStrategy::Draft {
        reference: format!("draft:{stem}"),
        source,
    })
}

fn active_file(active_dir: &Path, raw: &str) -> Result<PathBuf, CliError> {
    let stem = raw.strip_suffix(".yaml").unwrap_or(raw);
    Ok(active_dir.join(format!("{}.yaml", promote_stem(stem)?)))
}

/// A strategy file stem that cannot escape its directory.
fn promote_stem(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 96 {
        return Err(CliError::validation(
            "strategy",
            "invalid strategy file name",
        ));
    }
    if trimmed
        .chars()
        .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')))
    {
        return Err(CliError::validation(
            "strategy",
            format!("{trimmed:?} must use only ASCII letters, digits, '_' or '-'"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// `strategy new`: write a valid DSL v1 scaffold without overwriting anything.
fn create(args: &StrategyNewArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let Some(raw_name) = args.name.as_deref() else {
        return Err(CliError::validation(
            "name",
            "a strategy name is required in this non-interactive build: `algopal strategy new <NAME> [--out FILE]`",
        ));
    };
    let name = sanitize_name(raw_name)?;
    let slug = slugify(&name);
    let target = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("{slug}.yaml")));
    let scaffold = scaffold(&name);

    if target.exists() {
        return Err(CliError::validation(
            "file",
            format!("{} already exists; refusing to overwrite", target.display()),
        ));
    }

    // The scaffold is generated, so an invalid one is a bug rather than user
    // input; refusing to write it keeps `validate` and `new` in agreement.
    let parsed = parse_and_validate_yaml_strategy(&scaffold);
    if !parsed.valid {
        return Err(CliError::new(
            ErrorKind::Config,
            format!(
                "generated scaffold is invalid: {}",
                parsed.errors.join("; ")
            ),
        ));
    }

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(&target).map_err(|error| {
        CliError::validation(
            "file",
            format!("could not create {}: {error}", target.display()),
        )
    })?;
    if let Err(error) = file.write_all(scaffold.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(&target);
        return Err(CliError::validation(
            "file",
            format!("could not write {}: {error}", target.display()),
        ));
    }
    drop(file);

    out.text(&format!("created {}", target.display()))?;
    out.text("edit the conditions, then validate with `algopal strategy validate <FILE>`")?;

    Ok(Outcome::Done {
        data: json!({
            "path": target.to_string_lossy(),
            "name": name,
            "slug": slug,
            "created": true,
        }),
    })
}

/// `strategy explain`: evaluate one built-in over the local bars.
async fn explain(args: &StrategyExplainArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let id = parse_id(&args.id)?;
    let definition = StrategyRegistry::definition(id);
    let timeframe = parse_timeframe(&args.tf)?;
    let symbol = canonical_symbol(&args.symbol);
    let end = WallClock.now();
    let start = match &args.from {
        Some(text) => parse_date(text, "from")?,
        None => Timestamp::from_millisecond(0).map_err(|error| {
            CliError::validation(
                "from",
                format!("could not build the default range: {error}"),
            )
        })?,
    };
    if start >= end {
        return Err(CliError::validation(
            "from",
            "--from must be before the current time (the range is half-open)",
        ));
    }

    let history = load_history(&symbol, timeframe, start, end).await?;
    let Some(venue) = history.venue else {
        return Err(missing_history(&symbol, timeframe, start, end, &history));
    };
    require_minimum(&symbol, history.candles.len())?;

    let total = history.candles.len();
    let signals = signal_window(id, &history.candles, args.limit);
    let header = ExplainHeader {
        definition,
        id,
        symbol: &symbol,
        timeframe,
        venue,
        total,
    };
    print_explain(out, &header, &signals)?;

    Ok(Outcome::Done {
        data: json!({
            "strategy": strategy_meta(definition),
            "symbol": symbol,
            "timeframe": timeframe_name(timeframe),
            "venue": venue_name(venue),
            "historyRoot": history.root.to_string_lossy(),
            "candleCount": total,
            "window": {
                "startIndex": signals.first,
                "endIndex": total - 1,
                "bars": signals.bars,
            },
            "counts": {
                "buy": signals.buy,
                "sell": signals.sell,
                "hold": signals.hold,
            },
            "signals": signals.rows,
        }),
    })
}

/// Signals and vote counts of the reported window.
struct SignalWindow {
    /// Index of the first reported bar.
    first: usize,
    /// Number of reported bars.
    bars: usize,
    /// `BUY` vote count.
    buy: usize,
    /// `SELL` vote count.
    sell: usize,
    /// `HOLD` vote count.
    hold: usize,
    /// One JSON row per reported bar, oldest first.
    rows: Vec<Value>,
}

/// Evaluates `id` over the last `limit` bars of a fully warmed-up series.
///
/// The snapshot is built from the whole series, so the first reported bar has
/// the same indicator history it would have in a backtest; `limit == 0`
/// reports every bar.
fn signal_window(id: StrategyId, candles: &[Candle], limit: usize) -> SignalWindow {
    let snapshot = IndicatorSnapshot::from_candles(candles);
    let total = candles.len();
    let bars = if limit == 0 { total } else { limit.min(total) };
    let first = total - bars;

    let mut buy = 0_usize;
    let mut sell = 0_usize;
    let mut hold = 0_usize;
    let mut rows = Vec::with_capacity(bars);
    for index in first..total {
        let signal = evaluate_strategy_at_bar(id, candles, &snapshot, index);
        match signal {
            StrategySignal::Buy => buy += 1,
            StrategySignal::Sell => sell += 1,
            _ => hold += 1,
        }
        rows.push(json!({
            "index": index,
            "time": candles[index].time.to_string(),
            "close": candles[index].close.to_string(),
            "signal": signal.as_str(),
        }));
    }

    SignalWindow {
        first,
        bars,
        buy,
        sell,
        hold,
        rows,
    }
}

/// Header fields of the human-readable signal table.
struct ExplainHeader<'a> {
    /// Strategy metadata.
    definition: &'a StrategyDefinition,
    /// Strategy id.
    id: StrategyId,
    /// Instrument symbol.
    symbol: &'a str,
    /// Bar interval.
    timeframe: Timeframe,
    /// Venue that served the bars.
    venue: ProviderId,
    /// Number of bars in the sample.
    total: usize,
}

/// Writes the human-readable signal table; JSON mode ignores it.
fn print_explain(
    out: &mut Output,
    header: &ExplainHeader<'_>,
    signals: &SignalWindow,
) -> Result<(), CliError> {
    out.text(&format!(
        "{} ({}) on {} {} at {}",
        header.definition.name,
        header.id.as_str(),
        header.symbol,
        timeframe_name(header.timeframe),
        venue_name(header.venue)
    ))?;
    out.text(&format!(
        "bars: {}  window: {}..={}  buy: {}  sell: {}  hold: {}",
        header.total,
        signals.first,
        header.total - 1,
        signals.buy,
        signals.sell,
        signals.hold
    ))?;
    out.text(&format!(
        "{:<6} {:<22} {:>14} SIGNAL",
        "INDEX", "OPEN TIME", "CLOSE"
    ))?;
    for signal in &signals.rows {
        out.text(&format!(
            "{:<6} {:<22} {:>14} {}",
            signal["index"].as_u64().unwrap_or_default(),
            signal["time"].as_str().unwrap_or_default(),
            signal["close"].as_str().unwrap_or_default(),
            signal["signal"].as_str().unwrap_or_default()
        ))?;
    }
    Ok(())
}

/// Parses an id, rejecting an unknown spelling instead of falling back.
fn parse_id(text: &str) -> Result<StrategyId, CliError> {
    text.parse::<StrategyId>().map_err(|error| {
        CliError::validation(
            "id",
            format!(
                "{error}; run `algopal strategy list` for the {} built-in ids",
                StrategyId::COUNT
            ),
        )
    })
}

/// Wire-safe metadata block shared by `show` and `explain`.
fn strategy_meta(definition: &StrategyDefinition) -> Value {
    json!({
        "id": definition.id.as_str(),
        "name": definition.name,
        "category": definition.category.as_str(),
    })
}

/// Parameter schema of one strategy, in declaration order.
fn params_json(definition: &StrategyDefinition) -> Vec<Value> {
    definition
        .params
        .iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "default": spec.default,
                "kind": kind_name(spec.kind),
                "min": spec.min,
                "max": spec.max,
                "summary": spec.summary,
            })
        })
        .collect()
}

/// Stable wire spelling of a parameter kind.
fn kind_name(kind: ParamKind) -> &'static str {
    match kind {
        ParamKind::Whole => "whole",
        ParamKind::Continuous => "continuous",
    }
}

/// Formats a parameter value without a trailing `.0` when it is integral.
fn format_param(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

/// Builds the JSON payload of a validated YAML strategy.
fn strategy_json(file: &Path, strategy: &ParsedYamlStrategy) -> Value {
    json!({
        "file": file.to_string_lossy(),
        "valid": true,
        "name": strategy.name,
        "description": strategy.description,
        "entryConditions": strategy.entry_conditions,
        "exitConditions": strategy.exit_conditions,
        "riskPerTradePct": strategy.risk_per_trade_pct,
        "stopLossAtrMult": strategy.stop_loss_atr_mult,
        "takeProfitRR": strategy.take_profit_rr,
        "trailingStopAtrMult": strategy.trailing_stop_atr_mult,
        "cooldownBars": strategy.cooldown_bars,
        "warnings": strategy.warnings,
        "errors": [],
    })
}

/// Validates a user-supplied strategy name for use as a scaffold stem.
///
/// Path separators and `..` are rejected before sanitization, so the name can
/// never address a file outside the destination directory.
fn sanitize_name(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::validation("name", "must not be empty"));
    }
    if trimmed.contains('\0') || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(CliError::validation(
            "name",
            "must not contain path separators; the name is a file stem, not a path",
        ));
    }
    if trimmed.contains("..") {
        return Err(CliError::validation(
            "name",
            "must not contain `..`; the name is a file stem, not a path",
        ));
    }
    let filtered: String = trimmed
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-' || *ch == ' ')
        .take(MAX_NAME_LEN)
        .collect();
    let filtered = filtered.trim();
    if filtered.is_empty() {
        return Err(CliError::validation(
            "name",
            "must contain at least one ASCII letter, digit, `_`, or `-`",
        ));
    }
    Ok(filtered.to_owned())
}

/// Lowercase, filesystem-safe stem derived from a sanitized name.
fn slugify(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if ch == '_' || ch == '-' {
            slug.push(ch);
        } else if ch == ' ' {
            slug.push('_');
        }
    }
    if slug.is_empty() {
        "strategy".to_owned()
    } else {
        slug
    }
}

/// The default DSL v1 scaffold, with the user's name quoted as a YAML scalar.
fn scaffold(name: &str) -> String {
    format!(
        "name: {name:?}\n\
         description: Declarative causal trend + momentum pullback research strategy\n\
         entry:\n\
         \x20 conditions:\n\
         \x20   - supertrend_up\n\
         \x20   - rsi_14 > 50\n\
         \x20   - cmf_20 > 0\n\
         exit:\n\
         \x20 conditions:\n\
         \x20   - supertrend_down\n\
         risk:\n\
         \x20 risk_per_trade_percent: 1.0\n\
         \x20 stop_loss_atr_multiplier: 2.0\n\
         \x20 leverage: 1\n"
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use ap_strategy::{StrategyId, parse_and_validate_yaml_strategy};

    use super::{params_json, sanitize_name, scaffold, slugify};
    use ap_strategy::StrategyRegistry;

    #[test]
    fn scaffold_is_valid_dsl_v1_and_keeps_the_requested_name() {
        let parsed = parse_and_validate_yaml_strategy(&scaffold("momentum v2"));

        assert!(parsed.valid, "errors: {:?}", parsed.errors);
        let strategy = parsed.strategy.unwrap();
        assert_eq!(strategy.name, "momentum v2");
        assert_eq!(strategy.entry_conditions.len(), 3);
        assert_eq!(strategy.exit_conditions, vec!["supertrend_down"]);
    }

    #[test]
    fn scaffold_name_is_quoted_so_yaml_scalars_stay_text() {
        let parsed = parse_and_validate_yaml_strategy(&scaffold("no"));

        assert!(parsed.valid);
        assert_eq!(parsed.strategy.unwrap().name, "no");
    }

    #[test]
    fn names_cannot_escape_the_destination() {
        for name in ["", "   ", "../evil", "a/b", "a\\b", ".."] {
            assert!(sanitize_name(name).is_err(), "{name:?} must be rejected");
        }
        assert_eq!(sanitize_name("  Momentum v2  ").unwrap(), "Momentum v2");
        assert_eq!(sanitize_name("ema!crossover").unwrap(), "emacrossover");
    }

    #[test]
    fn slugs_are_lowercase_and_safe() {
        assert_eq!(slugify("Momentum v2"), "momentum_v2");
        assert_eq!(slugify("ema-crossover"), "ema-crossover");
        assert_eq!(slugify("!!!"), "strategy");
    }

    #[test]
    fn every_strategy_exposes_its_parameter_schema() {
        for id in StrategyId::ALL {
            let definition = StrategyRegistry::definition(id);
            let params = params_json(definition);
            assert_eq!(params.len(), definition.params.len());
            for (value, spec) in params.iter().zip(definition.params) {
                assert_eq!(value["name"], spec.name);
                assert_eq!(value["default"], spec.default);
                assert!(value["kind"] == "whole" || value["kind"] == "continuous");
            }
        }
    }
}
