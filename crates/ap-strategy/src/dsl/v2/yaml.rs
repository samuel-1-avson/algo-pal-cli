//! The DSL v2 YAML document parser.
//!
//! The document shape is the `TARGET_ARCHITECTURE` §6.5 example: `version: 2`,
//! a name and description, typed `params`, an optional `timeframe` and
//! `universe`, `entry`/`exit` condition groups, and optional `risk` metadata.
//!
//! Parsing is strict by design. Unlike DSL v1, which only inspects a fixed
//! allowlist of strings, v2 rejects unknown top-level fields, unknown risk
//! fields, non-string conditions, fractional `int` parameters, and parameters
//! used without a declaration. That strictness is what makes a typed error
//! possible before a strategy can reach an evaluator.
//!
//! Document-level limits: [`MAX_SOURCE_BYTES`], [`MAX_CONDITIONS`],
//! [`MAX_PARAMS`], [`MAX_UNIVERSE`], and [`MAX_YAML_NESTING`] brackets. The
//! shared loader in [`crate::dsl::limits`] additionally enforces a 1 MiB input
//! cap, 32 levels of structural nesting, 256 alias expansions, and 10,000
//! expanded nodes. Every limit returns a typed error; no input panics.

use std::collections::{BTreeMap, BTreeSet};

use ap_core::enums::Timeframe;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::compile::Compiler;
use super::error::{DslV2Error, DslV2ErrorCode};
use super::model::{
    ConditionGroup, DslV2ParamDef, DslV2ParamKind, DslV2Risk, DslV2Sizing, DslV2Strategy, GroupKind,
};
use super::parser::parse_expression;
use super::timeframe::parse_timeframe;
use crate::dsl::limits::{DslYamlError, check_yaml_bytes, load_yaml_document};

pub use crate::dsl::limits::{
    MAX_ALIAS_EXPANSIONS, MAX_YAML_BYTES, MAX_YAML_DEPTH, MAX_YAML_NODES,
};

/// Longest accepted YAML document, in bytes.
pub const MAX_SOURCE_BYTES: usize = 16_384;

/// Maximum conditions across entry and exit.
pub const MAX_CONDITIONS: usize = 128;

/// Maximum declared parameters.
pub const MAX_PARAMS: usize = 32;

/// Maximum universe entries.
pub const MAX_UNIVERSE: usize = 32;

/// Maximum bracket nesting accepted in the raw document.
pub const MAX_YAML_NESTING: usize = 64;

/// Longest strategy name, in characters.
const MAX_NAME_CHARS: usize = 48;

/// Longest description, in characters.
const MAX_DESCRIPTION_CHARS: usize = 200;

/// Default description.
const DEFAULT_DESCRIPTION: &str = "DSL v2 declarative research strategy";

/// Fields accepted at the document root.
const TOP_LEVEL_FIELDS: [&str; 9] = [
    "version",
    "name",
    "description",
    "params",
    "universe",
    "timeframe",
    "entry",
    "exit",
    "risk",
];

/// Fields accepted inside `params.<name>`.
const PARAM_FIELDS: [&str; 5] = ["type", "default", "min", "max", "description"];

/// Fields accepted inside `risk`.
const RISK_FIELDS: [&str; 9] = [
    "risk_per_trade_percent",
    "stop_loss_atr_multiplier",
    "take_profit_rr",
    "trailing_stop_atr_multiplier",
    "cooldown_bars",
    "leverage",
    "stop",
    "take_profit",
    "size",
];

/// Fields accepted inside `risk.stop`.
const STOP_FIELDS: [&str; 2] = ["atr_mult", "atr_len"];

/// Fields accepted inside `risk.take_profit`.
const TAKE_PROFIT_FIELDS: [&str; 1] = ["r_multiple"];

/// Fields accepted inside `risk.size`.
const SIZE_FIELDS: [&str; 2] = ["method", "annual_vol_pct"];

/// Parses and compiles a DSL v2 YAML strategy with default parameter values.
///
/// # Errors
///
/// Returns one or more [`DslV2Error`] values. Document-shape problems stop
/// before compilation; expression errors from entry and exit are collected
/// together.
pub fn parse_dsl_v2(source: &str) -> Result<DslV2Strategy, Vec<DslV2Error>> {
    parse_dsl_v2_with_options(source, &BTreeMap::new())
}

/// Parses and compiles a DSL v2 strategy, overriding declared parameter
/// defaults.
///
/// Every override must name a declared parameter and satisfy its type and
/// `min`/`max` bounds. Overrides are applied before compilation, so the
/// compiled program uses the overridden constants.
///
/// # Errors
///
/// Returns `unknown_param` for an undeclared override name and
/// `param_out_of_range`/`wrong_type` for an invalid value, plus every error
/// [`parse_dsl_v2`] can return.
pub fn parse_dsl_v2_with_options(
    source: &str,
    overrides: &BTreeMap<String, f64>,
) -> Result<DslV2Strategy, Vec<DslV2Error>> {
    let document = load_document(source)?;
    let mapping = as_hash(&document).ok_or_else(|| {
        vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "the top level of a DSL v2 strategy must be a mapping",
        )]
    })?;

    check_top_level_fields(mapping)?;
    let version = document_version(mapping)?;
    let name = parse_name(mapping)?;
    let description = parse_description(mapping);
    let params = parse_params(mapping, overrides)?;
    let universe = parse_universe(mapping)?;
    let timeframe = parse_timeframe_field(mapping)?;
    let entry = parse_entry(mapping)?;
    let exit = parse_exit(mapping)?;
    let risk = parse_risk(mapping)?;

    let total_conditions = entry.conditions.len() + exit.conditions.len();
    if total_conditions > MAX_CONDITIONS {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::TooManyConditions,
            format!("a strategy may declare at most {MAX_CONDITIONS} conditions"),
        )]);
    }

    let mut compiler = Compiler::new(&params, timeframe);
    let entry_program = compiler.compile_group(&entry, "entry");
    let exit_program = compiler.compile_group(&exit, "exit");
    let (entry_program, exit_program) = match (entry_program, exit_program) {
        (Ok(entry), Ok(exit)) => (entry, exit),
        (Err(mut entry_errors), Err(exit_errors)) => {
            entry_errors.extend(exit_errors);
            return Err(entry_errors);
        }
        (Err(errors), Ok(_)) | (Ok(_), Err(errors)) => return Err(errors),
    };
    let program = compiler.finish(entry_program, exit_program);

    Ok(DslV2Strategy {
        name,
        description,
        version,
        timeframe,
        universe,
        params,
        risk,
        entry,
        exit,
        program,
    })
}

/// Loads exactly one YAML document, enforcing source limits first.
fn load_document(source: &str) -> Result<Yaml, Vec<DslV2Error>> {
    if source.trim().is_empty() {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::SourceEmpty,
            "YAML strategy definition is empty",
        )]);
    }
    // The 1 MiB hard cap is checked before the smaller document cap so that a
    // multi-megabyte source is refused without scanning it as YAML.
    check_yaml_bytes(source).map_err(|error| vec![load_error(error)])?;
    if source.len() > MAX_SOURCE_BYTES {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::SourceTooLarge,
            format!(
                "YAML strategy is {} bytes; the maximum is {MAX_SOURCE_BYTES}",
                source.len()
            ),
        )]);
    }
    check_nesting(source)?;
    load_yaml_document(source).map_err(|error| vec![load_error(error)])
}

/// Maps a bounded-loader refusal onto the DSL v2 error type.
fn load_error(error: DslYamlError) -> DslV2Error {
    match error {
        DslYamlError::Empty => DslV2Error::new(
            DslV2ErrorCode::SourceEmpty,
            "YAML strategy definition is empty",
        ),
        DslYamlError::MultipleDocuments => DslV2Error::new(
            DslV2ErrorCode::YamlSyntax,
            "YAML strategy must contain exactly one document",
        ),
        DslYamlError::Syntax(message) => DslV2Error::new(
            DslV2ErrorCode::YamlSyntax,
            format!("YAML syntax error: {message}"),
        ),
        DslYamlError::ResourceLimitExceeded(exceeded) => DslV2Error::resource_limit(exceeded),
    }
}

/// Rejects a bracket tower before the YAML library can recurse into it.
fn check_nesting(source: &str) -> Result<(), Vec<DslV2Error>> {
    let mut depth = 0_usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in source.chars() {
        if let Some(active) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' | '(' => {
                depth += 1;
                if depth > MAX_YAML_NESTING {
                    return Err(vec![DslV2Error::new(
                        DslV2ErrorCode::SourceTooDeep,
                        format!("YAML nesting exceeds {MAX_YAML_NESTING} levels"),
                    )]);
                }
            }
            ']' | '}' | ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

fn check_top_level_fields(mapping: &Hash) -> Result<(), Vec<DslV2Error>> {
    let mut errors = Vec::new();
    for key in mapping.keys() {
        let Some(name) = key_name(key) else {
            errors.push(DslV2Error::new(
                DslV2ErrorCode::Schema,
                "every top-level YAML key must be a string",
            ));
            continue;
        };
        if !TOP_LEVEL_FIELDS.contains(&name) {
            errors.push(DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("unknown top-level field `{name}`"),
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn document_version(mapping: &Hash) -> Result<u32, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "version") else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            "missing required `version` field; DSL v2 documents declare `version: 2`",
        )]);
    };
    let Some(value) = integer(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`version` must be the integer 2",
        )]);
    };
    if value != 2 {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::UnsupportedVersion,
            format!("version {value} is not supported; this parser implements version 2"),
        )]);
    }
    Ok(2)
}

fn parse_name(mapping: &Hash) -> Result<String, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "name") else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            "missing required `name` field",
        )]);
    };
    let Some(text) = scalar_string(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`name` must be a string",
        )]);
    };
    let name = sanitize_name(text);
    if name.is_empty() {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            "`name` is empty after removing unsupported characters",
        )]);
    }
    Ok(name)
}

fn parse_description(mapping: &Hash) -> String {
    let Some(node) = map_get(mapping, "description") else {
        return DEFAULT_DESCRIPTION.to_owned();
    };
    let Some(text) = scalar_string(node) else {
        return DEFAULT_DESCRIPTION.to_owned();
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return DEFAULT_DESCRIPTION.to_owned();
    }
    trimmed.chars().take(MAX_DESCRIPTION_CHARS).collect()
}

fn parse_params(
    mapping: &Hash,
    overrides: &BTreeMap<String, f64>,
) -> Result<BTreeMap<String, DslV2ParamDef>, Vec<DslV2Error>> {
    let mut params: BTreeMap<String, DslV2ParamDef> = BTreeMap::new();
    if let Some(node) = map_get(mapping, "params") {
        let Some(hash) = as_hash(node) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "`params` must be a mapping",
            )]);
        };
        if hash.len() > MAX_PARAMS {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::TooManyParams,
                format!("a strategy may declare at most {MAX_PARAMS} parameters"),
            )]);
        }
        for (key, value) in hash {
            let Some(name) = key_name(key) else {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    "parameter names must be strings",
                )]);
            };
            if !is_param_name(name) {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    format!(
                        "parameter name `{name}` must start with a lowercase letter and contain only lowercase letters, digits, and underscores"
                    ),
                )]);
            }
            let definition = parse_param_definition(name, value)?;
            params.insert(name.to_owned(), definition);
        }
    }

    for (name, value) in overrides {
        let Some(definition) = params.get_mut(name) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::UnknownParam,
                format!("override names parameter `{name}`, which the document does not declare"),
            )]);
        };
        definition
            .validate(*value, None)
            .map_err(|error| vec![error])?;
        definition.default = *value;
    }
    Ok(params)
}

fn parse_param_definition(name: &str, node: &Yaml) -> Result<DslV2ParamDef, Vec<DslV2Error>> {
    let Some(hash) = as_hash(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("parameter `{name}` must be a mapping"),
        )]);
    };
    for key in hash.keys() {
        let Some(field) = key_name(key) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("parameter `{name}` has a non-string field name"),
            )]);
        };
        if !PARAM_FIELDS.contains(&field) {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("unknown field `{field}` in parameter `{name}`"),
            )]);
        }
    }
    let Some(kind_node) = map_get(hash, "type") else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            format!("parameter `{name}` is missing `type`"),
        )]);
    };
    let Some(kind_text) = scalar_string(kind_node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("parameter `{name}` `type` must be `int` or `number`"),
        )]);
    };
    let Some(kind) = DslV2ParamKind::from_ident(kind_text) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("parameter `{name}` has unsupported type `{kind_text}`"),
        )]);
    };
    let Some(default_node) = map_get(hash, "default") else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            format!("parameter `{name}` is missing `default`"),
        )]);
    };
    let Some(default) = number(default_node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("parameter `{name}` `default` must be a number"),
        )]);
    };
    let min = optional_number(hash, "min", name)?;
    let max = optional_number(hash, "max", name)?;
    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::InvalidField,
            format!("parameter `{name}` has `min` greater than `max`"),
        )]);
    }
    let definition = DslV2ParamDef {
        kind,
        default,
        min,
        max,
    };
    definition
        .validate(default, None)
        .map_err(|error| vec![error])?;
    Ok(definition)
}

fn optional_number(hash: &Hash, field: &str, param: &str) -> Result<Option<f64>, Vec<DslV2Error>> {
    match map_get(hash, field) {
        None => Ok(None),
        Some(node) => match number(node) {
            Some(value) => Ok(Some(value)),
            None => Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("parameter `{param}` `{field}` must be a number"),
            )]),
        },
    }
}

fn parse_universe(mapping: &Hash) -> Result<Vec<String>, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "universe") else {
        return Ok(Vec::new());
    };
    let Yaml::Array(items) = node else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`universe` must be a list of instrument symbols",
        )]);
    };
    if items.len() > MAX_UNIVERSE {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("`universe` may contain at most {MAX_UNIVERSE} symbols"),
        )]);
    }
    let mut universe = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for item in items {
        let Some(symbol) = scalar_string(item) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "every `universe` entry must be a string",
            )]);
        };
        let symbol = symbol.trim();
        if symbol.is_empty() || symbol.chars().count() > 32 {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::InvalidField,
                "a `universe` symbol must be 1..=32 characters",
            )]);
        }
        if !seen.insert(symbol.to_owned()) {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("duplicate `universe` symbol `{symbol}`"),
            )]);
        }
        universe.push(symbol.to_owned());
    }
    Ok(universe)
}

fn parse_timeframe_field(mapping: &Hash) -> Result<Option<Timeframe>, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "timeframe") else {
        return Ok(None);
    };
    let Some(text) = scalar_string(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`timeframe` must be a string",
        )]);
    };
    match parse_timeframe(text) {
        Some(timeframe) => Ok(Some(timeframe)),
        None => Err(vec![DslV2Error::new(
            DslV2ErrorCode::UnsupportedTimeframe,
            format!("unsupported timeframe \"{text}\"; use 1m, 5m, 15m, 1h, 4h, or 1d"),
        )]),
    }
}

fn parse_entry(mapping: &Hash) -> Result<ConditionGroup, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "entry") else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            "missing required `entry` block",
        )]);
    };
    parse_group(node, "entry", true)
}

fn parse_exit(mapping: &Hash) -> Result<ConditionGroup, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "exit") else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            "missing required `exit` block",
        )]);
    };
    parse_group(node, "exit", false)
}

fn parse_group(
    node: &Yaml,
    path: &str,
    allow_long: bool,
) -> Result<ConditionGroup, Vec<DslV2Error>> {
    let Some(hash) = as_hash(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("`{path}` must be a mapping with `all` or `any`"),
        )]);
    };
    let mut group_node = node;
    if allow_long {
        let has_long = map_get(hash, "long").is_some();
        let has_short = map_get(hash, "short").is_some();
        if has_short {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "`entry.short` is not supported; DSL v2 strategies are long-only",
            )]);
        }
        if has_long {
            if hash.len() != 1 {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    "`entry` must use either `long` or `all`/`any`, not both",
                )]);
            }
            let Some(long) = map_get(hash, "long") else {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    "`entry.long` is missing",
                )]);
            };
            group_node = long;
        }
    }
    let Some(group) = as_hash(group_node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("`{path}` must be a mapping with `all` or `any`"),
        )]);
    };
    if group.len() != 1 {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("`{path}` must contain exactly one of `all` or `any`"),
        )]);
    }
    let (kind, list_node) = if let Some(list) = map_get(group, "all") {
        (GroupKind::All, list)
    } else if let Some(list) = map_get(group, "any") {
        (GroupKind::Any, list)
    } else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("`{path}` must contain `all` or `any`"),
        )]);
    };
    let Yaml::Array(items) = list_node else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!(
                "`{path}.{}` must be a list of condition strings",
                kind.as_str()
            ),
        )]);
    };
    if items.is_empty() {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::MissingField,
            format!("`{path}.{}` needs at least one condition", kind.as_str()),
        )]);
    }
    let mut conditions = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let condition_path = format!("{path}.{}[{index}]", kind.as_str());
        let Some(text) = scalar_string(item) else {
            return Err(vec![
                DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    format!("`{condition_path}` must be a string expression"),
                )
                .at_path(condition_path),
            ]);
        };
        let expr =
            parse_expression(text).map_err(|error| vec![error.or_path(condition_path.clone())])?;
        conditions.push(expr);
    }
    Ok(ConditionGroup { kind, conditions })
}

#[allow(clippy::too_many_lines)] // one block per risk field keeps the precedence explicit
fn parse_risk(mapping: &Hash) -> Result<DslV2Risk, Vec<DslV2Error>> {
    let Some(node) = map_get(mapping, "risk") else {
        return Ok(DslV2Risk::default());
    };
    let Some(hash) = as_hash(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`risk` must be a mapping",
        )]);
    };
    for key in hash.keys() {
        let Some(field) = key_name(key) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "`risk` keys must be strings",
            )]);
        };
        if !RISK_FIELDS.contains(&field) {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("unknown `risk` field `{field}`"),
            )]);
        }
    }
    let mut risk = DslV2Risk::default();

    if let Some(value) = optional_risk_number(hash, "risk_per_trade_percent")? {
        risk.risk_per_trade_pct = value.clamp(0.1, 3.0);
    }
    if let Some(value) = optional_risk_number(hash, "stop_loss_atr_multiplier")? {
        risk.stop_loss_atr_mult = value.clamp(0.5, 5.0);
    }
    if let Some(value) = optional_risk_number(hash, "take_profit_rr")? {
        risk.take_profit_rr = take_profit(value);
    }
    if let Some(value) = optional_risk_number(hash, "trailing_stop_atr_multiplier")? {
        risk.trailing_stop_atr_mult = trailing(value);
    }
    if let Some(value) = optional_risk_integer(hash, "cooldown_bars")? {
        risk.cooldown_bars = clamp_cooldown(value);
    }
    if let Some(value) = optional_risk_integer(hash, "leverage")? {
        if value != 1 {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::UnsupportedLeverage,
                "leverage above (or below) 1x is not supported by DSL v2",
            )]);
        }
        risk.leverage = 1;
    }

    if let Some(stop_node) = map_get(hash, "stop") {
        let Some(stop) = as_hash(stop_node) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "`risk.stop` must be a mapping",
            )]);
        };
        for key in stop.keys() {
            let Some(field) = key_name(key) else {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    "`risk.stop` keys must be strings",
                )]);
            };
            if !STOP_FIELDS.contains(&field) {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    format!("unknown `risk.stop` field `{field}`"),
                )]);
            }
        }
        if let Some(value) = optional_risk_number(stop, "atr_mult")? {
            risk.stop_loss_atr_mult = value.clamp(0.5, 5.0);
        }
        if let Some(value) = optional_risk_integer(stop, "atr_len")? {
            if !(1..=200).contains(&value) {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::InvalidField,
                    "`risk.stop.atr_len` must be between 1 and 200",
                )]);
            }
            risk.stop_loss_atr_len = u32::try_from(value).unwrap_or(1);
        }
    }

    if let Some(take_profit_node) = map_get(hash, "take_profit") {
        let Some(take_profit_hash) = as_hash(take_profit_node) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "`risk.take_profit` must be a mapping",
            )]);
        };
        for key in take_profit_hash.keys() {
            let Some(field) = key_name(key) else {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    "`risk.take_profit` keys must be strings",
                )]);
            };
            if !TAKE_PROFIT_FIELDS.contains(&field) {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    format!("unknown `risk.take_profit` field `{field}`"),
                )]);
            }
        }
        if let Some(value) = optional_risk_number(take_profit_hash, "r_multiple")? {
            risk.take_profit_rr = take_profit(value);
        }
    }

    risk.sizing = parse_sizing(hash)?;
    Ok(risk)
}

fn parse_sizing(risk: &Hash) -> Result<Option<DslV2Sizing>, Vec<DslV2Error>> {
    let Some(node) = map_get(risk, "size") else {
        return Ok(None);
    };
    let Some(hash) = as_hash(node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`risk.size` must be a mapping",
        )]);
    };
    for key in hash.keys() {
        let Some(field) = key_name(key) else {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                "`risk.size` keys must be strings",
            )]);
        };
        if !SIZE_FIELDS.contains(&field) {
            return Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("unknown `risk.size` field `{field}`"),
            )]);
        }
    }
    let Some(method_node) = map_get(hash, "method") else {
        return Ok(None);
    };
    let Some(method) = scalar_string(method_node) else {
        return Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            "`risk.size.method` must be a string",
        )]);
    };
    match method {
        "vol_target" => {
            let Some(percent_node) = map_get(hash, "annual_vol_pct") else {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::MissingField,
                    "`risk.size.method: vol_target` requires `annual_vol_pct`",
                )]);
            };
            let Some(percent) = integer(percent_node) else {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::Schema,
                    "`risk.size.annual_vol_pct` must be an integer",
                )]);
            };
            if !(1..=100).contains(&percent) {
                return Err(vec![DslV2Error::new(
                    DslV2ErrorCode::InvalidField,
                    "`risk.size.annual_vol_pct` must be between 1 and 100",
                )]);
            }
            #[allow(clippy::cast_sign_loss)] // range-checked above
            Ok(Some(DslV2Sizing::VolTarget {
                annual_vol_pct: u32::try_from(percent).unwrap_or(1),
            }))
        }
        "fixed_fraction" => Ok(Some(DslV2Sizing::FixedFraction)),
        "fixed_notional" => Ok(Some(DslV2Sizing::FixedNotional)),
        other => Err(vec![DslV2Error::new(
            DslV2ErrorCode::Schema,
            format!("unsupported `risk.size.method` `{other}`"),
        )]),
    }
}

fn optional_risk_number(hash: &Hash, field: &str) -> Result<Option<f64>, Vec<DslV2Error>> {
    match map_get(hash, field) {
        None => Ok(None),
        Some(node) => match number(node) {
            Some(value) if value.is_finite() => Ok(Some(value)),
            _ => Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("`risk.{field}` must be a finite number"),
            )]),
        },
    }
}

fn optional_risk_integer(hash: &Hash, field: &str) -> Result<Option<i64>, Vec<DslV2Error>> {
    match map_get(hash, field) {
        None => Ok(None),
        Some(node) => match integer(node) {
            Some(value) => Ok(Some(value)),
            None => Err(vec![DslV2Error::new(
                DslV2ErrorCode::Schema,
                format!("`risk.{field}` must be an integer"),
            )]),
        },
    }
}

/// Reproduces the v1 take-profit clamp and two-decimal rounding.
fn take_profit(value: f64) -> Option<f64> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(round_two(value.clamp(0.8, 8.0)))
}

/// Reproduces the v1 trailing-stop clamp and two-decimal rounding.
fn trailing(value: f64) -> Option<f64> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    Some(round_two(value.clamp(0.8, 5.0)))
}

fn round_two(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn clamp_cooldown(value: i64) -> u32 {
    #[allow(clippy::cast_sign_loss)] // clamped to 0..=12 first
    let bars = value.clamp(0, 12) as u32;
    bars
}

fn as_hash(node: &Yaml) -> Option<&Hash> {
    match node {
        Yaml::Hash(hash) => Some(hash),
        _ => None,
    }
}

fn map_get<'a>(hash: &'a Hash, key: &str) -> Option<&'a Yaml> {
    hash.get(&Yaml::String(key.to_owned()))
}

fn key_name(node: &Yaml) -> Option<&str> {
    match node {
        Yaml::String(text) => Some(text.as_str()),
        _ => None,
    }
}

fn scalar_string(node: &Yaml) -> Option<&str> {
    match node {
        Yaml::String(text) => Some(text.as_str()),
        _ => None,
    }
}

fn integer(node: &Yaml) -> Option<i64> {
    match node {
        Yaml::Integer(value) => Some(*value),
        _ => None,
    }
}

fn number(node: &Yaml) -> Option<f64> {
    match node {
        #[allow(clippy::cast_precision_loss)] // DSL numbers are inside 2^53
        Yaml::Integer(value) => Some(*value as f64),
        Yaml::Real(text) => text.parse::<f64>().ok().filter(|value| value.is_finite()),
        _ => None,
    }
}

fn is_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    if name.len() > 32 {
        return false;
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

fn sanitize_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut filtered = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch.is_whitespace() {
            filtered.push(ch);
        }
    }
    filtered.chars().take(MAX_NAME_CHARS).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const VALID: &str = "version: 2\nname: demo\nparams:\n  fast: {type: int, default: 20, min: 5, max: 100}\ntimeframe: 1h\nentry:\n  long:\n    all:\n      - close > ema(close, $fast)\nexit:\n  any:\n    - close < ema(close, $fast)\n";

    #[test]
    fn a_minimal_v2_document_compiles() {
        let strategy = parse_dsl_v2(VALID).unwrap();
        assert_eq!(strategy.name, "demo");
        assert_eq!(strategy.version, 2);
        assert_eq!(strategy.params.len(), 1);
        assert_eq!(strategy.entry.kind, GroupKind::All);
        assert_eq!(strategy.exit.kind, GroupKind::Any);
    }

    #[test]
    fn overrides_are_applied_and_bounded() {
        let mut overrides = BTreeMap::new();
        overrides.insert("fast".to_owned(), 30.0);
        let strategy = parse_dsl_v2_with_options(VALID, &overrides).unwrap();
        let fast = strategy.params.get("fast").unwrap().default;
        assert!((fast - 30.0).abs() < f64::EPSILON);

        overrides.insert("fast".to_owned(), 101.0);
        let errors = parse_dsl_v2_with_options(VALID, &overrides).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::ParamOutOfRange);

        overrides.clear();
        overrides.insert("nope".to_owned(), 1.0);
        let errors = parse_dsl_v2_with_options(VALID, &overrides).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::UnknownParam);
    }

    #[test]
    fn truncated_documents_do_not_panic() {
        for end in 0..VALID.len() {
            let _ = parse_dsl_v2(&VALID[..end]);
        }
    }

    #[test]
    fn oversized_documents_are_rejected() {
        let huge = format!("{VALID}\n#{}", "x".repeat(MAX_SOURCE_BYTES));
        let errors = parse_dsl_v2(&huge).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::SourceTooLarge);
    }

    #[test]
    fn deep_yaml_is_rejected_before_parsing() {
        let deep = format!(
            "{}x{}",
            "[".repeat(MAX_YAML_NESTING + 1),
            "]".repeat(MAX_YAML_NESTING + 1)
        );
        let errors = parse_dsl_v2(&deep).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::SourceTooDeep);
    }

    #[test]
    fn version_is_required_and_must_be_two() {
        let missing = "name: demo\nentry: {all: [close > open]}\nexit: {any: [close < open]}\n";
        assert_eq!(
            parse_dsl_v2(missing).unwrap_err()[0].code,
            DslV2ErrorCode::MissingField
        );
        let one = missing.replace("name:", "version: 1\nname:");
        assert_eq!(
            parse_dsl_v2(&one).unwrap_err()[0].code,
            DslV2ErrorCode::UnsupportedVersion
        );
    }

    #[test]
    fn unknown_top_level_fields_are_rejected() {
        let source = format!("{VALID}extra: 1\n");
        let errors = parse_dsl_v2(&source).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::Schema);
        assert!(errors[0].message.contains("extra"));
    }

    #[test]
    fn short_entries_are_rejected() {
        let source = VALID.replace("long:\n    all:", "short:\n    all:");
        let errors = parse_dsl_v2(&source).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::Schema);
    }

    #[test]
    fn invalid_condition_reports_its_path() {
        let source = VALID.replace("close < ema(close, $fast)", "bogus_metric > 1");
        let errors = parse_dsl_v2(&source).unwrap_err();
        assert_eq!(errors[0].code, DslV2ErrorCode::UnknownIdentifier);
        assert!(
            errors[0]
                .path
                .as_deref()
                .unwrap_or_default()
                .contains("exit")
        );
    }
}
