//! Hard resource limits shared by the DSL v1 and DSL v2 YAML front ends.
//!
//! Both front ends used `yaml_rust2::YamlLoader`, which resolves an alias by
//! **cloning** the anchored subtree. A ten-level "billion laughs" document of a
//! few hundred bytes therefore expands to billions of `Yaml` values inside the
//! loader, before any schema check can run: the process aborts on allocation
//! failure instead of returning a parse error.
//!
//! [`load_yaml_document`] replaces that loader with an event-driven one that
//! enforces the caps below while it builds the tree, and abandons the document
//! the moment one of them would be exceeded. Nothing is ever parsed twice and
//! no input panics:
//!
//! - [`MAX_YAML_BYTES`]: checked before the scanner starts;
//! - [`MAX_YAML_DEPTH`]: mappings and sequences nested inside each other;
//! - [`MAX_ALIAS_EXPANSIONS`]: `*name` occurrences in one document;
//! - [`MAX_YAML_NODES`]: scalars, collections, mapping keys, and the nodes an
//!   alias expansion copies.
//!
//! An anchored subtree is also retained in the anchor table, so peak memory is
//! at most twice [`MAX_YAML_NODES`] nodes plus the source itself: bounded, and
//! small enough that a refused document costs no more than an accepted one.

use std::collections::BTreeMap;
use std::fmt;

use yaml_rust2::Yaml;
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser, Tag};
use yaml_rust2::scanner::TScalarStyle;
use yaml_rust2::yaml::Hash;

/// Longest YAML source any strategy parser accepts, in bytes (1 MiB).
///
/// This is the outer hard bound. The DSL v1 and DSL v2 front ends keep their
/// smaller document caps (6,000 UTF-16 units and 16 KiB) for the frozen
/// fixtures; this cap exists so no future caller can hand the loader an
/// arbitrarily large string.
pub const MAX_YAML_BYTES: usize = 1_048_576;

/// Deepest mapping/sequence nesting accepted, counted from the document root.
pub const MAX_YAML_DEPTH: usize = 32;

/// Most alias (`*name`) expansions accepted in one document.
pub const MAX_ALIAS_EXPANSIONS: usize = 256;

/// Most nodes in one expanded document: scalars, mappings, sequences, mapping
/// keys, and every node an alias expansion copies.
pub const MAX_YAML_NODES: usize = 10_000;

/// A hard limit that a YAML document exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DslYamlLimit {
    /// [`MAX_YAML_BYTES`].
    InputBytes,
    /// [`MAX_YAML_DEPTH`].
    NestingDepth,
    /// [`MAX_ALIAS_EXPANSIONS`].
    AliasExpansions,
    /// [`MAX_YAML_NODES`].
    ExpandedNodes,
}

impl DslYamlLimit {
    /// The stable lowercase name used in diagnostics and tests.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InputBytes => "yaml_input_bytes",
            Self::NestingDepth => "yaml_nesting_depth",
            Self::AliasExpansions => "yaml_alias_expansions",
            Self::ExpandedNodes => "yaml_expanded_nodes",
        }
    }
}

impl fmt::Display for DslYamlLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A document refused because it exceeded a hard resource limit.
///
/// `value` is the measured size at the point of refusal (for example the
/// attempted nesting depth or the would-be node count), so a caller can report
/// exactly how far over the document went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimitExceeded {
    /// Which limit the document crossed.
    pub limit: DslYamlLimit,
    /// Measured value that crossed the cap.
    pub value: u64,
    /// The hard cap.
    pub max: u64,
}

impl fmt::Display for ResourceLimitExceeded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "resource limit exceeded: {} is {}; the maximum is {}",
            self.limit, self.value, self.max
        )
    }
}

impl std::error::Error for ResourceLimitExceeded {}

/// Why [`load_yaml_document`] refused a source.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DslYamlError {
    /// The source held no YAML document at all.
    Empty,
    /// The source held more than one `---` document.
    MultipleDocuments,
    /// The scanner or this loader rejected the syntax.
    Syntax(String),
    /// A hard resource limit was exceeded.
    ResourceLimitExceeded(ResourceLimitExceeded),
}

impl fmt::Display for DslYamlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("the YAML source contains no document"),
            Self::MultipleDocuments => {
                formatter.write_str("the YAML source contains more than one document")
            }
            Self::Syntax(message) => formatter.write_str(message),
            Self::ResourceLimitExceeded(exceeded) => write!(formatter, "{exceeded}"),
        }
    }
}

impl std::error::Error for DslYamlError {}

impl From<ResourceLimitExceeded> for DslYamlError {
    fn from(exceeded: ResourceLimitExceeded) -> Self {
        Self::ResourceLimitExceeded(exceeded)
    }
}

/// Rejects a source above [`MAX_YAML_BYTES`] without parsing a single byte.
///
/// # Errors
///
/// Returns [`DslYamlError::ResourceLimitExceeded`] with
/// [`DslYamlLimit::InputBytes`] when `source` is larger than the cap.
pub fn check_yaml_bytes(source: &str) -> Result<(), DslYamlError> {
    if source.len() > MAX_YAML_BYTES {
        return Err(DslYamlError::ResourceLimitExceeded(exceeded(
            DslYamlLimit::InputBytes,
            as_u64(source.len()),
            MAX_YAML_BYTES,
        )));
    }
    Ok(())
}

/// Loads exactly one YAML document while enforcing every hard resource limit.
///
/// The tree is built from `yaml_rust2`'s event stream rather than
/// `YamlLoader`, because the loader has already cloned an aliased subtree by
/// the time a caller could inspect it. Here an expansion is measured first and
/// refused before the clone; the document is abandoned at the event that would
/// cross a cap, so a bomb never allocates more than [`MAX_YAML_NODES`] nodes.
///
/// # Errors
///
/// - [`DslYamlError::Empty`] when the source contains no document;
/// - [`DslYamlError::MultipleDocuments`] when it contains more than one;
/// - [`DslYamlError::Syntax`] when the scanner rejects the text;
/// - [`DslYamlError::ResourceLimitExceeded`] when any cap is crossed.
pub fn load_yaml_document(source: &str) -> Result<Yaml, DslYamlError> {
    check_yaml_bytes(source)?;

    let mut parser = Parser::new_from_str(source);
    let mut loader = BoundedLoader::default();
    loop {
        match parser.next_token() {
            Ok((event, mark)) => {
                let finished = event == Event::StreamEnd;
                loader.on_event(event, mark);
                if finished || loader.stop.is_some() {
                    break;
                }
            }
            Err(error) => {
                loader.stop = Some(Stop::Syntax(error.to_string()));
                break;
            }
        }
    }
    loader.finish()
}

/// Internal reason the loader stopped early.
#[derive(Debug)]
enum Stop {
    /// A hard cap was crossed.
    Limit(ResourceLimitExceeded),
    /// The event stream is malformed.
    Syntax(String),
}

/// One open mapping or sequence.
#[derive(Debug)]
struct Frame {
    /// The collection being built.
    node: Yaml,
    /// Anchor id declared on the collection, or `0`.
    anchor: usize,
    /// Nodes in this subtree so far, including the collection and its keys.
    size: u64,
}

/// An event receiver that builds the tree under hard caps.
#[derive(Debug, Default)]
struct BoundedLoader {
    /// Documents completed so far.
    documents: u64,
    /// The first completed document, which is the only acceptable one.
    document: Option<Yaml>,
    /// Root of the document currently being built.
    root: Option<Yaml>,
    /// Open collections, outermost first.
    stack: Vec<Frame>,
    /// Pending mapping key per open mapping, with its subtree size.
    keys: Vec<(Yaml, u64)>,
    /// Anchor id to `(subtree, subtree size)`.
    anchors: BTreeMap<usize, (Yaml, u64)>,
    /// Nodes created so far, alias-expanded nodes included.
    nodes: u64,
    /// Alias expansions seen so far.
    aliases: u64,
    /// Set once the document must be refused.
    stop: Option<Stop>,
}

impl MarkedEventReceiver for BoundedLoader {
    fn on_event(&mut self, event: Event, _mark: yaml_rust2::scanner::Marker) {
        if self.stop.is_some() {
            return;
        }
        if let Err(stop) = self.handle(event) {
            self.stop = Some(stop);
        }
    }
}

impl BoundedLoader {
    /// Applies one event to the tree, rejecting the document on the first cap.
    fn handle(&mut self, event: Event) -> Result<(), Stop> {
        match event {
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentStart => Ok(()),
            Event::DocumentEnd => self.close_document(),
            Event::SequenceStart(anchor, _) => self.open(false, anchor),
            Event::MappingStart(anchor, _) => self.open(true, anchor),
            Event::SequenceEnd => {
                let Some(frame) = self.stack.pop() else {
                    return Err(Stop::Syntax(
                        "the YAML sequence ended before it started".to_owned(),
                    ));
                };
                self.insert(frame.node, frame.size, frame.anchor)
            }
            Event::MappingEnd => {
                if self.keys.pop().is_none() {
                    return Err(Stop::Syntax(
                        "the YAML mapping ended before it started".to_owned(),
                    ));
                }
                let Some(frame) = self.stack.pop() else {
                    return Err(Stop::Syntax(
                        "the YAML mapping ended before it started".to_owned(),
                    ));
                };
                self.insert(frame.node, frame.size, frame.anchor)
            }
            Event::Scalar(value, style, anchor, tag) => {
                self.grow(1)?;
                let node = scalar_node(value, style, tag);
                self.insert(node, 1, anchor)
            }
            Event::Alias(anchor) => {
                self.aliases = self.aliases.saturating_add(1);
                if self.aliases > as_u64(MAX_ALIAS_EXPANSIONS) {
                    return Err(exceeded(
                        DslYamlLimit::AliasExpansions,
                        self.aliases,
                        MAX_ALIAS_EXPANSIONS,
                    )
                    .into());
                }
                // Measure the copy before making it: this is the only place a
                // "billion laughs" document could allocate without bound.
                let size = self.anchors.get(&anchor).map_or(1, |(_, size)| *size);
                self.grow(size)?;
                let node = match self.anchors.get(&anchor) {
                    Some((node, _)) => node.clone(),
                    None => Yaml::BadValue,
                };
                self.insert(node, size, 0)
            }
        }
    }

    /// Starts a collection, checking the nesting depth first.
    fn open(&mut self, mapping: bool, anchor: usize) -> Result<(), Stop> {
        let depth = as_u64(self.stack.len()).saturating_add(1);
        if depth > as_u64(MAX_YAML_DEPTH) {
            return Err(exceeded(DslYamlLimit::NestingDepth, depth, MAX_YAML_DEPTH).into());
        }
        self.grow(1)?;
        let node = if mapping {
            Yaml::Hash(Hash::new())
        } else {
            Yaml::Array(Vec::new())
        };
        self.stack.push(Frame {
            node,
            anchor,
            size: 1,
        });
        if mapping {
            self.keys.push((Yaml::BadValue, 0));
        }
        Ok(())
    }

    /// Adds one node (or an alias-expanded subtree) to the count.
    fn grow(&mut self, added: u64) -> Result<(), Stop> {
        let total = self.nodes.saturating_add(added);
        if total > as_u64(MAX_YAML_NODES) {
            return Err(exceeded(DslYamlLimit::ExpandedNodes, total, MAX_YAML_NODES).into());
        }
        self.nodes = total;
        Ok(())
    }

    /// Attaches a finished node to its parent, or makes it the document root.
    fn insert(&mut self, node: Yaml, size: u64, anchor: usize) -> Result<(), Stop> {
        if anchor > 0 {
            // Mirrors `YamlLoader`: an anchored subtree is retained separately
            // so later aliases can copy it. Bounded by the node cap.
            self.anchors.insert(anchor, (node.clone(), size));
        }
        let Some(parent) = self.stack.last_mut() else {
            self.root = Some(node);
            return Ok(());
        };
        match &mut parent.node {
            Yaml::Array(items) => {
                items.push(node);
                parent.size = parent.size.saturating_add(size);
                Ok(())
            }
            Yaml::Hash(hash) => {
                let Some(slot) = self.keys.last_mut() else {
                    return Err(Stop::Syntax(
                        "a value arrived outside any YAML mapping".to_owned(),
                    ));
                };
                if slot.0.is_badvalue() {
                    slot.0 = node;
                    slot.1 = size;
                    return Ok(());
                }
                let key = std::mem::replace(&mut slot.0, Yaml::BadValue);
                let key_size = slot.1;
                if hash.contains_key(&key) {
                    return Err(Stop::Syntax(format!("{key:?}: duplicated key in mapping")));
                }
                hash.insert(key, node);
                parent.size = parent.size.saturating_add(key_size).saturating_add(size);
                Ok(())
            }
            _ => Err(Stop::Syntax(
                "a YAML collection ended before it started".to_owned(),
            )),
        }
    }

    /// Completes the current document.
    fn close_document(&mut self) -> Result<(), Stop> {
        if !self.stack.is_empty() || !self.keys.is_empty() {
            return Err(Stop::Syntax(
                "the YAML document ended inside a collection".to_owned(),
            ));
        }
        let node = self.root.take().unwrap_or(Yaml::BadValue);
        self.documents = self.documents.saturating_add(1);
        if self.documents == 1 {
            self.document = Some(node);
        }
        Ok(())
    }

    /// Returns the single document or the typed refusal.
    fn finish(mut self) -> Result<Yaml, DslYamlError> {
        if let Some(stop) = self.stop.take() {
            return Err(match stop {
                Stop::Limit(exceeded) => DslYamlError::ResourceLimitExceeded(exceeded),
                Stop::Syntax(message) => DslYamlError::Syntax(message),
            });
        }
        if self.documents == 0 {
            return Err(DslYamlError::Empty);
        }
        if self.documents > 1 {
            return Err(DslYamlError::MultipleDocuments);
        }
        self.document.take().ok_or(DslYamlError::Empty)
    }
}

impl From<ResourceLimitExceeded> for Stop {
    fn from(exceeded: ResourceLimitExceeded) -> Self {
        Self::Limit(exceeded)
    }
}

/// Builds the refusal payload, widening `usize` caps to the reported `u64`.
fn exceeded(limit: DslYamlLimit, value: u64, max: usize) -> ResourceLimitExceeded {
    ResourceLimitExceeded {
        limit,
        value,
        max: as_u64(max),
    }
}

/// Widens a length or count to `u64` without a truncating cast.
fn as_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Converts one scalar event exactly like `yaml_rust2::YamlLoader` does.
///
/// That conversion lives on a private method of `YamlLoader`, so it is
/// reproduced here; changing it would change how `true`, `1`, `1.5`, and
/// `null` are read out of a strategy document.
fn scalar_node(value: String, style: TScalarStyle, tag: Option<Tag>) -> Yaml {
    if style != TScalarStyle::Plain {
        return Yaml::String(value);
    }
    if let Some(Tag { handle, suffix }) = tag {
        if handle == "tag:yaml.org,2002:" {
            return match suffix.as_str() {
                "bool" => value.parse::<bool>().map_or(Yaml::BadValue, Yaml::Boolean),
                "int" => value.parse::<i64>().map_or(Yaml::BadValue, Yaml::Integer),
                "float" => {
                    if is_yaml_float(&value) {
                        Yaml::Real(value)
                    } else {
                        Yaml::BadValue
                    }
                }
                "null" => match value.as_str() {
                    "~" | "null" => Yaml::Null,
                    _ => Yaml::BadValue,
                },
                _ => Yaml::String(value),
            };
        }
        return Yaml::String(value);
    }
    Yaml::from_str(&value)
}

/// Recognizes every float spelling `yaml_rust2` accepts.
fn is_yaml_float(value: &str) -> bool {
    matches!(
        value,
        ".inf"
            | ".Inf"
            | ".INF"
            | "+.inf"
            | "+.Inf"
            | "+.INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | ".nan"
            | "NaN"
            | ".NAN"
    ) || value.parse::<f64>().is_ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn scalars_keep_their_yaml_types() {
        assert_eq!(Yaml::from_str("42"), Yaml::Integer(42));
        assert_eq!(Yaml::from_str("true"), Yaml::Boolean(true));
        assert_eq!(Yaml::from_str("~"), Yaml::Null);
        assert!(matches!(Yaml::from_str("3.14"), Yaml::Real(_)));
        assert_eq!(Yaml::from_str("close"), Yaml::String("close".to_owned()));
    }

    #[test]
    fn one_document_loads_and_a_second_is_refused() {
        let document = load_yaml_document("a: 1\n").unwrap();
        assert_eq!(document["a"], Yaml::Integer(1));

        let error = load_yaml_document("a: 1\n---\nb: 2\n").unwrap_err();
        assert_eq!(error, DslYamlError::MultipleDocuments);
    }

    #[test]
    fn duplicate_keys_are_refused() {
        let error = load_yaml_document("a: 1\na: 2\n").unwrap_err();
        assert!(matches!(error, DslYamlError::Syntax(_)));
    }

    #[test]
    fn aliases_expand_to_the_anchored_value() {
        let document = load_yaml_document("a: &x [1, 2]\nb: *x\n").unwrap();
        assert_eq!(document["b"], document["a"]);
    }
}
