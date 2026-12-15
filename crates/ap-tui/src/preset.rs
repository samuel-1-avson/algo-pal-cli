//! Named layout presets and per-workspace profile persistence (`layouts/*.toml`).
//!
//! Presets provide curated split trees and optional workspace/chart/overlay
//! defaults tailored to specific workflows (`Scalping`, `Swing`, `Quant Lab`,
//! `Ops Monitor`, and `Default Hero`). Users can also save and restore their
//! own customized workspace splits as portable TOML files under
//! `<config_dir>/layouts/<name>.toml` without editing code.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::layout::{
    Axis, LayoutNode, LayoutTree, MAX_RATIO, MIN_RATIO, Split, SplitBounds, SplitId,
};
use crate::state::{ChartStyle, OverlayPreset, PaneId, Workspace};
use crate::theme::ThemeName;

/// Environment variable overriding the root configuration directory.
pub const ENV_CONFIG_DIR: &str = "ALGOPAL_CONFIG_DIR";

/// Maximum length of a user-saved layout profile name.
const MAX_NAME_LEN: usize = 48;

/// Built-in workflow layout presets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LayoutPreset {
    /// Content-sized hero layout (`Report` in Research, `Chart` in Markets).
    #[default]
    Default,
    /// Fast L2 + chart view with bands/VWAP and fast order-ticket execution.
    Scalping,
    /// Multi-day Heikin-Ashi + EMA view with compact order book & macro strip.
    Swing,
    /// Research Strategy Lab + full-height Braille Report + Intelligence grid.
    QuantLab,
    /// Governance Health & BLAKE3 Audit priority + Positions/Blotter focus.
    OpsMonitor,
}

impl LayoutPreset {
    /// All built-in layout presets in display/cycle order.
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Scalping,
        Self::Swing,
        Self::QuantLab,
        Self::OpsMonitor,
    ];

    /// Stable kebab-case identifier used in TOML and CLI commands.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Scalping => "scalping",
            Self::Swing => "swing",
            Self::QuantLab => "quant-lab",
            Self::OpsMonitor => "ops-monitor",
        }
    }

    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default Hero",
            Self::Scalping => "Scalping",
            Self::Swing => "Swing",
            Self::QuantLab => "Quant Lab",
            Self::OpsMonitor => "Ops Monitor",
        }
    }

    /// Concise summary shown in palette entries and toast notifications.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Default => "Balanced hero Chart & Report with bounded sidebars",
            Self::Scalping => "Wide Order Book + HD Candle + BB/VWAP + fast Order Ticket",
            Self::Swing => "Full-width Heikin-Ashi + EMA trend + News/Calendar strip",
            Self::QuantLab => "Strategy Lab & full Report + Braille + Intelligence grid",
            Self::OpsMonitor => "Governance Health & Audit + Positions & Bot Fleet monitor",
        }
    }

    /// Next preset in cycle order, wrapping at the end.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Default => Self::Scalping,
            Self::Scalping => Self::Swing,
            Self::Swing => Self::QuantLab,
            Self::QuantLab => Self::OpsMonitor,
            Self::OpsMonitor => Self::Default,
        }
    }

    /// Materializes this preset into a validated [`LayoutProfile`].
    #[must_use]
    pub fn profile(self) -> LayoutProfile {
        let mut workspaces = BTreeMap::new();
        for workspace in Workspace::ALL {
            workspaces.insert(
                workspace.as_str().to_owned(),
                LayoutNodeDto::from_node(tree_for(self, workspace).root()),
            );
        }
        let (workspace, chart_style, overlay_preset) = match self {
            Self::Default => (None, None, None),
            Self::Scalping => (
                Some("markets".to_owned()),
                Some(ChartStyle::HdCandle.as_str().to_owned()),
                Some(OverlayPreset::BandsVwap.as_str().to_owned()),
            ),
            Self::Swing => (
                Some("markets".to_owned()),
                Some(ChartStyle::HdHeikinAshi.as_str().to_owned()),
                Some(OverlayPreset::TrendEma.as_str().to_owned()),
            ),
            Self::QuantLab => (
                Some("research".to_owned()),
                Some(ChartStyle::BrailleLine.as_str().to_owned()),
                Some(OverlayPreset::FullSuite.as_str().to_owned()),
            ),
            Self::OpsMonitor => (Some("governance".to_owned()), None, None),
        };
        LayoutProfile {
            schema_version: LayoutProfile::SCHEMA_VERSION,
            name: self.as_str().to_owned(),
            description: self.description().to_owned(),
            workspace,
            theme: None,
            chart_style,
            overlay_preset,
            workspaces,
        }
    }
}

impl fmt::Display for LayoutPreset {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for LayoutPreset {
    type Err = PresetError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "default" | "reset" | "hero" => Ok(Self::Default),
            "scalping" | "scalp" => Ok(Self::Scalping),
            "swing" => Ok(Self::Swing),
            "quant-lab" | "quant_lab" | "quantlab" | "quant" => Ok(Self::QuantLab),
            "ops-monitor" | "ops_monitor" | "opsmonitor" | "ops" => Ok(Self::OpsMonitor),
            other => Err(PresetError::UnknownPreset(other.to_owned())),
        }
    }
}

/// Errors produced when parsing, validating, saving, or loading layout profiles.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PresetError {
    /// Profile name is empty, too long, or contains disallowed characters.
    #[error("invalid layout name `{0}`: use 1..=48 ASCII letters, digits, hyphens, or underscores")]
    InvalidName(String),
    /// Caller attempted to overwrite a built-in preset name.
    #[error("layout name `{0}` is reserved by a built-in preset; choose another name")]
    ReservedName(String),
    /// Unknown built-in preset identifier.
    #[error("unknown layout `{0}`; expected default, scalping, swing, quant-lab, or ops-monitor")]
    UnknownPreset(String),
    /// Schema version mismatch or malformed TOML structure.
    #[error("invalid layout profile: {0}")]
    InvalidProfile(String),
    /// TOML serialization or deserialization error.
    #[error("layout TOML error: {0}")]
    Toml(String),
    /// Platform configuration directory could not be resolved.
    #[error("could not locate user config directory for layouts")]
    NoConfigDir,
    /// Filesystem I/O failure.
    #[error("layout I/O failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Serializable split orientation matching [`Axis`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AxisDto {
    /// Left/right columns separated by a vertical divider.
    Horizontal,
    /// Top/bottom rows separated by a horizontal divider.
    Vertical,
}

impl From<Axis> for AxisDto {
    fn from(axis: Axis) -> Self {
        match axis {
            Axis::Horizontal => Self::Horizontal,
            Axis::Vertical => Self::Vertical,
        }
    }
}

impl From<AxisDto> for Axis {
    fn from(axis: AxisDto) -> Self {
        match axis {
            AxisDto::Horizontal => Self::Horizontal,
            AxisDto::Vertical => Self::Vertical,
        }
    }
}

/// Serializable tiling node for TOML layout persistence.
///
/// Scalar fields strictly precede child tables (`first`, `second`) so
/// `toml::to_string_pretty` always emits valid TOML without `ValueAfterTable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LayoutNodeDto {
    /// Leaf holding a single workspace pane index.
    Pane {
        /// Zero-based pane index within the workspace (`0..panes.len()`).
        pane: usize,
    },
    /// Binary split node dividing space between two children.
    Split {
        /// Split orientation (`horizontal` or `vertical`).
        axis: AxisDto,
        /// Per-mille share `[100..=900]` given to `first`.
        ratio: u16,
        /// Optional minimum cells for `first`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_first: Option<u16>,
        /// Optional maximum cells for `first`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_first: Option<u16>,
        /// Optional minimum cells reserved for `second`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_second: Option<u16>,
        /// Left or top child subtree.
        first: Box<Self>,
        /// Right or bottom child subtree.
        second: Box<Self>,
    },
}

impl LayoutNodeDto {
    /// Converts a runtime [`LayoutNode`] into its serializable DTO form.
    #[must_use]
    pub fn from_node(node: &LayoutNode) -> Self {
        match node {
            LayoutNode::Pane(id) => Self::Pane { pane: id.index() },
            LayoutNode::Split(split) => Self::Split {
                axis: AxisDto::from(split.axis),
                ratio: split.ratio,
                min_first: (split.bounds.min_first > 1).then_some(split.bounds.min_first),
                max_first: split.bounds.max_first,
                min_second: (split.bounds.min_second > 1).then_some(split.bounds.min_second),
                first: Box::new(Self::from_node(&split.first)),
                second: Box::new(Self::from_node(&split.second)),
            },
        }
    }

    /// Converts this DTO node back into a runtime [`LayoutNode`].
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::InvalidProfile`] when a ratio is outside
    /// `[MIN_RATIO, MAX_RATIO]` or bounds conflict.
    pub fn into_node(&self) -> Result<LayoutNode, PresetError> {
        match self {
            Self::Pane { pane } => Ok(LayoutNode::Pane(PaneId::new(*pane))),
            Self::Split {
                axis,
                ratio,
                min_first,
                max_first,
                min_second,
                first,
                second,
            } => {
                if !(MIN_RATIO..=MAX_RATIO).contains(ratio) {
                    return Err(PresetError::InvalidProfile(format!(
                        "split ratio {ratio} must be within {MIN_RATIO}..={MAX_RATIO}"
                    )));
                }
                let min_f = min_first.unwrap_or(1).max(1);
                let min_s = min_second.unwrap_or(1).max(1);
                if let Some(max_f) = max_first
                    && *max_f < min_f
                {
                    return Err(PresetError::InvalidProfile(format!(
                        "max_first ({max_f}) must be >= min_first ({min_f})"
                    )));
                }
                let bounds = SplitBounds {
                    min_first: min_f,
                    max_first: *max_first,
                    min_second: min_s,
                };
                Ok(LayoutNode::Split(Split::with_bounds(
                    SplitId::new(0),
                    Axis::from(*axis),
                    *ratio,
                    bounds,
                    first.into_node()?,
                    second.into_node()?,
                )))
            }
        }
    }
}

/// Complete portable layout profile covering workspace splits and optional view settings.
///
/// Scalar fields precede the `workspaces` map so TOML serialization stays clean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutProfile {
    /// Profile schema version (must equal [`Self::SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Safe filename/identifier for this layout.
    pub name: String,
    /// Human-readable description of the workflow this layout supports.
    #[serde(default)]
    pub description: String,
    /// Optional workspace to activate (`research`, `markets`, `execution`, `intelligence`, `governance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Optional theme id to apply when loading this layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Optional Markets chart style id (`hd_candle`, `hd_heikin_ashi`, `braille_line`, `braille_area`, `classic_ascii`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart_style: Option<String>,
    /// Optional Markets overlay preset id (`trend_ema`, `bands_vwap`, `full_suite`, `clean`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_preset: Option<String>,
    /// Per-workspace split trees keyed by lowercase workspace name.
    pub workspaces: BTreeMap<String, LayoutNodeDto>,
}

impl LayoutProfile {
    /// Current layout profile schema version.
    pub const SCHEMA_VERSION: u32 = 1;

    /// Serializes this profile into formatted TOML after validating its contents.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError`] if validation or TOML encoding fails.
    pub fn to_toml(&self) -> Result<String, PresetError> {
        self.validate()?;
        toml::to_string_pretty(self).map_err(|error| PresetError::Toml(error.to_string()))
    }

    /// Parses and validates a [`LayoutProfile`] from a TOML string.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError`] on malformed TOML, unsupported schema version,
    /// invalid identifier, or malformed workspace pane trees.
    pub fn from_toml(text: &str) -> Result<Self, PresetError> {
        let profile: Self =
            toml::from_str(text).map_err(|error| PresetError::Toml(error.to_string()))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Validates all metadata, optional view settings, and per-workspace pane trees.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError`] describing the first broken invariant.
    pub fn validate(&self) -> Result<(), PresetError> {
        if self.schema_version != Self::SCHEMA_VERSION {
            return Err(PresetError::InvalidProfile(format!(
                "unsupported schema_version {}; expected {}",
                self.schema_version,
                Self::SCHEMA_VERSION
            )));
        }
        validate_profile_name(&self.name)?;
        if let Some(ws) = &self.workspace {
            Workspace::parse_id(ws)
                .ok_or_else(|| PresetError::InvalidProfile(format!("unknown workspace `{ws}`")))?;
        }
        if let Some(theme) = &self.theme {
            theme
                .parse::<ThemeName>()
                .map_err(|error| PresetError::InvalidProfile(error.to_string()))?;
        }
        if let Some(style) = &self.chart_style {
            ChartStyle::parse_id(style).ok_or_else(|| {
                PresetError::InvalidProfile(format!("unknown chart_style `{style}`"))
            })?;
        }
        if let Some(overlays) = &self.overlay_preset {
            OverlayPreset::parse_id(overlays).ok_or_else(|| {
                PresetError::InvalidProfile(format!("unknown overlay_preset `{overlays}`"))
            })?;
        }
        let _ = self.resolved_trees()?;
        Ok(())
    }

    /// Resolves and validates every workspace tree inside this profile.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::InvalidProfile`] when a workspace key is unknown,
    /// pane indices are duplicated or missing, or split constraints fail.
    pub fn resolved_trees(&self) -> Result<Vec<(Workspace, LayoutTree)>, PresetError> {
        if self.workspaces.is_empty() {
            return Err(PresetError::InvalidProfile(
                "layout profile must define at least one workspace".to_owned(),
            ));
        }
        let mut out = Vec::with_capacity(self.workspaces.len());
        for (key, dto) in &self.workspaces {
            let workspace = Workspace::parse_id(key).ok_or_else(|| {
                PresetError::InvalidProfile(format!("unknown workspace key `{key}`"))
            })?;
            let node = dto.into_node()?;
            let tree = LayoutTree::from_root(node)
                .map_err(|reason| PresetError::InvalidProfile(format!("{key}: {reason}")))?;
            validate_workspace_panes(workspace, &tree)?;
            out.push((workspace, tree));
        }
        Ok(out)
    }
}

/// Validates that `name` is safe to use as a filename stem (`[A-Za-z0-9_-]`, `1..=48`).
///
/// # Errors
///
/// Returns [`PresetError::InvalidName`] when `name` is empty, longer than 48
/// characters, or contains path separators, dots, or whitespace.
pub fn validate_profile_name(name: &str) -> Result<(), PresetError> {
    if name.is_empty()
        || name.len() > MAX_NAME_LEN
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(PresetError::InvalidName(name.to_owned()));
    }
    Ok(())
}

/// Whether `name` matches any built-in [`LayoutPreset`] name or alias.
#[must_use]
pub fn is_reserved_preset_name(name: &str) -> bool {
    LayoutPreset::from_str(name).is_ok()
}

/// Resolves the user configuration directory (`ALGOPAL_CONFIG_DIR`, or the platform
/// `algopal` directory) using an injected environment lookup.
#[must_use]
pub fn config_dir_with<E>(env: E) -> Option<PathBuf>
where
    E: Fn(&str) -> Option<OsString>,
{
    let non_empty = |key: &str| {
        env(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(override_dir) = non_empty(ENV_CONFIG_DIR) {
        return Some(override_dir);
    }
    #[cfg(target_os = "windows")]
    {
        non_empty("APPDATA")
            .or_else(|| non_empty("USERPROFILE").map(|home| home.join("AppData").join("Roaming")))
            .map(|root| root.join("algopal"))
    }
    #[cfg(target_os = "macos")]
    {
        non_empty("HOME").map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("algopal")
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        non_empty("XDG_CONFIG_HOME")
            .or_else(|| non_empty("HOME").map(|home| home.join(".config")))
            .map(|root| root.join("algopal"))
    }
}

/// Resolves the user configuration directory from process environment variables.
#[must_use]
pub fn default_config_dir() -> Option<PathBuf> {
    config_dir_with(|key| std::env::var_os(key))
}

/// Resolves the user `layouts/` directory using an injected environment lookup.
#[must_use]
pub fn layouts_dir_with<E>(env: E) -> Option<PathBuf>
where
    E: Fn(&str) -> Option<OsString>,
{
    config_dir_with(env).map(|dir| dir.join("layouts"))
}

/// Resolves the platform user `layouts/` directory from process environment variables.
#[must_use]
pub fn default_layouts_dir() -> Option<PathBuf> {
    layouts_dir_with(|key| std::env::var_os(key))
}

/// Resolves the user `tearsheets/` directory using an injected environment lookup.
#[must_use]
pub fn tearsheets_dir_with<E>(env: E) -> Option<PathBuf>
where
    E: Fn(&str) -> Option<OsString>,
{
    config_dir_with(env).map(|dir| dir.join("tearsheets"))
}

/// Resolves the platform user `tearsheets/` directory from process environment variables.
#[must_use]
pub fn default_tearsheets_dir() -> Option<PathBuf> {
    tearsheets_dir_with(|key| std::env::var_os(key))
}

/// Atomically writes `profile` as `<name>.toml` inside `dir`.
///
/// Built-in preset names cannot be overwritten on disk.
///
/// # Errors
///
/// Returns [`PresetError`] on invalid/reserved names, symlink targets, TOML
/// serialization failure, or filesystem errors.
pub fn save_profile_to_dir(dir: &Path, profile: &LayoutProfile) -> Result<PathBuf, PresetError> {
    validate_profile_name(&profile.name)?;
    if is_reserved_preset_name(&profile.name) {
        return Err(PresetError::ReservedName(profile.name.clone()));
    }
    let payload = profile.to_toml()?;
    fs::create_dir_all(dir)?;

    let final_path = dir.join(format!("{}.toml", profile.name));
    if let Ok(meta) = fs::symlink_metadata(&final_path)
        && meta.file_type().is_symlink()
    {
        return Err(PresetError::InvalidProfile(format!(
            "refusing to write through symlink `{}`",
            final_path.display()
        )));
    }
    let tmp_path = dir.join(format!("{}.toml.tmp", profile.name));
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
    }
    if let Err(rename_err) = fs::rename(&tmp_path, &final_path) {
        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
            if let Err(second_err) = fs::rename(&tmp_path, &final_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(PresetError::Io(second_err));
            }
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(PresetError::Io(rename_err));
        }
    }
    Ok(final_path)
}

/// Reads and validates `<name>.toml` from `dir`.
///
/// # Errors
///
/// Returns [`PresetError`] on invalid name, missing file, or invalid TOML/schema.
pub fn load_profile_from_dir(dir: &Path, name: &str) -> Result<LayoutProfile, PresetError> {
    validate_profile_name(name)?;
    let path = dir.join(format!("{name}.toml"));
    let text = fs::read_to_string(path)?;
    LayoutProfile::from_toml(&text)
}

/// Lists sorted saved layout names (`*.toml` stems) in `dir`.
///
/// Returns an empty list if `dir` does not exist yet.
///
/// # Errors
///
/// Returns [`PresetError::Io`] if `dir` exists but cannot be read.
pub fn list_profiles_in_dir(dir: &Path) -> Result<Vec<String>, PresetError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "toml")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && validate_profile_name(stem).is_ok()
        {
            names.push(stem.to_owned());
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

fn validate_workspace_panes(workspace: Workspace, tree: &LayoutTree) -> Result<(), PresetError> {
    let expected_len = workspace.panes().len();
    let ids = tree.pane_ids();
    if ids.len() != expected_len {
        return Err(PresetError::InvalidProfile(format!(
            "{} requires {expected_len} panes, got {}",
            workspace.as_str(),
            ids.len()
        )));
    }
    let mut seen = vec![false; expected_len];
    for id in ids {
        let index = id.index();
        let Some(slot) = seen.get_mut(index) else {
            return Err(PresetError::InvalidProfile(format!(
                "{}: pane id {index} out of range 0..{expected_len}",
                workspace.as_str()
            )));
        };
        if *slot {
            return Err(PresetError::InvalidProfile(format!(
                "{}: duplicate pane id {index}",
                workspace.as_str()
            )));
        }
        *slot = true;
    }
    if seen.into_iter().any(|present| !present) {
        return Err(PresetError::InvalidProfile(format!(
            "{}: missing one or more required panes 0..{expected_len}",
            workspace.as_str()
        )));
    }
    Ok(())
}

fn pane(index: usize) -> LayoutNode {
    LayoutNode::Pane(PaneId::new(index))
}

fn split_b(
    axis: Axis,
    ratio: u16,
    min_first: u16,
    max_first: Option<u16>,
    min_second: u16,
    first: LayoutNode,
    second: LayoutNode,
) -> LayoutNode {
    LayoutNode::Split(Split::with_bounds(
        SplitId::new(0),
        axis,
        ratio,
        SplitBounds {
            min_first,
            max_first,
            min_second,
        },
        first,
        second,
    ))
}

fn must_tree(root: LayoutNode) -> LayoutTree {
    LayoutTree::from_root(root).unwrap_or_else(|_| LayoutTree::three_pane_default())
}

fn tree_for(preset: LayoutPreset, workspace: Workspace) -> LayoutTree {
    match (preset, workspace) {
        // Scalping: Watchlist/Cal left | Chart (66%) + Order Book (34%) over News strip
        (LayoutPreset::Scalping, Workspace::Markets) => {
            let left = split_b(Axis::Vertical, 640, 12, None, 6, pane(0), pane(4));
            let top = split_b(Axis::Horizontal, 660, 26, None, 20, pane(1), pane(2));
            let right = split_b(Axis::Vertical, 780, 12, None, 4, top, pane(3));
            must_tree(split_b(
                Axis::Horizontal,
                230,
                20,
                Some(28),
                44,
                left,
                right,
            ))
        }
        // Scalping Execution: Order Ticket left, Blotter stacked over Positions right
        (LayoutPreset::Scalping, Workspace::Execution) => {
            let right = split_b(Axis::Vertical, 520, 8, None, 8, pane(1), pane(2));
            must_tree(split_b(
                Axis::Horizontal,
                440,
                28,
                Some(56),
                28,
                pane(0),
                right,
            ))
        }

        // Swing: Watchlist+Book left | Wide Chart over side-by-side News + Calendar
        (LayoutPreset::Swing, Workspace::Markets) => {
            let left = split_b(Axis::Vertical, 560, 12, None, 8, pane(0), pane(2));
            let bottom = split_b(Axis::Horizontal, 500, 18, None, 18, pane(3), pane(4));
            let right = split_b(Axis::Vertical, 760, 12, None, 5, pane(1), bottom);
            must_tree(split_b(
                Axis::Horizontal,
                240,
                22,
                Some(34),
                40,
                left,
                right,
            ))
        }
        (LayoutPreset::Swing, Workspace::Research) => {
            let left = split_b(Axis::Vertical, 460, 9, None, 9, pane(0), pane(1));
            must_tree(split_b(
                Axis::Horizontal,
                280,
                26,
                Some(50),
                32,
                left,
                pane(2),
            ))
        }

        // Quant Lab: taller Strategy Lab + wide Report; Intelligence highlights Strategies
        (LayoutPreset::QuantLab, Workspace::Research) => {
            let left = split_b(Axis::Vertical, 360, 8, None, 10, pane(0), pane(1));
            must_tree(split_b(
                Axis::Horizontal,
                300,
                28,
                Some(52),
                32,
                left,
                pane(2),
            ))
        }
        (LayoutPreset::QuantLab, Workspace::Intelligence) => {
            let right = split_b(Axis::Vertical, 500, 8, None, 8, pane(0), pane(2));
            must_tree(split_b(Axis::Horizontal, 560, 32, None, 24, pane(1), right))
        }

        // Ops Monitor: Governance Health + Risk Policy top, Audit bottom
        (LayoutPreset::OpsMonitor, Workspace::Governance) => {
            let top = split_b(Axis::Horizontal, 500, 24, None, 24, pane(2), pane(0));
            must_tree(split_b(Axis::Vertical, 580, 10, None, 8, top, pane(1)))
        }
        (LayoutPreset::OpsMonitor, Workspace::Execution) => {
            let top = split_b(Axis::Horizontal, 500, 24, None, 24, pane(2), pane(1));
            must_tree(split_b(Axis::Vertical, 620, 10, None, 8, top, pane(0)))
        }
        (LayoutPreset::OpsMonitor, Workspace::Intelligence) => {
            let bottom = split_b(Axis::Horizontal, 540, 24, None, 24, pane(1), pane(2));
            must_tree(split_b(Axis::Vertical, 540, 9, None, 9, pane(0), bottom))
        }

        (_, Workspace::Research) => LayoutTree::research_hero_default(),
        (_, Workspace::Markets) => LayoutTree::markets_hero_default(),
        (_, Workspace::Execution | Workspace::Intelligence | Workspace::Governance) => {
            LayoutTree::three_pane_default()
        }
    }
}
