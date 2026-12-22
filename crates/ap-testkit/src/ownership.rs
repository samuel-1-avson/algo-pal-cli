//! Who owns which golden file.
//!
//! `fixtures/golden/` is shared by two producers. `MANIFEST.json` in that folder
//! lists every file under exactly one of them, so a producer can check its own
//! complete set without touching or judging the other's. The web exporter reads
//! the same list in `scripts/golden-manifest.ts`.

use std::collections::BTreeSet;

use serde::Deserialize;

/// Schema version of `fixtures/golden/MANIFEST.json`.
const MANIFEST_SCHEMA: u64 = 1;

/// A program that writes golden files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureProducer {
    /// The web reference, exported by `scripts/export-golden-fixtures.ts`.
    WebReference,
    /// The Rust v2 studies, written and checked by the CPCV and Reality Check
    /// tests of `ap-backtest`.
    RustV2,
}

/// The ownership list of the golden folder.
///
/// A third producer, or a missing one, does not deserialize: its files would be
/// listed without anybody checking them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoldenManifest {
    schema: u64,
    producers: Producers,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Producers {
    #[serde(rename = "web-reference-v0")]
    web_reference: ProducerFiles,
    #[serde(rename = "algopal-v2-rust")]
    rust_v2: ProducerFiles,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProducerFiles {
    files: Vec<String>,
}

impl GoldenManifest {
    /// The files of one producer as `/`-separated paths, in listed order.
    #[must_use]
    pub fn files(&self, producer: FixtureProducer) -> &[String] {
        match producer {
            FixtureProducer::WebReference => &self.producers.web_reference.files,
            FixtureProducer::RustV2 => &self.producers.rust_v2.files,
        }
    }

    /// Compares the list with the files that are there. Empty means that every
    /// file is present and has exactly one owner.
    #[must_use]
    pub fn problems(&self, on_disk: &[String]) -> Vec<String> {
        let mut problems = Vec::new();
        if self.schema != MANIFEST_SCHEMA {
            problems.push(format!(
                "schema is {}, expected {MANIFEST_SCHEMA}",
                self.schema
            ));
        }
        let (mut listed, mut repeated) = (BTreeSet::new(), BTreeSet::new());
        for producer in [FixtureProducer::WebReference, FixtureProducer::RustV2] {
            for file in self.files(producer) {
                if !listed.insert(file) {
                    repeated.insert(file);
                }
            }
        }
        let on_disk: BTreeSet<&String> = on_disk.iter().collect();
        let mut name = |problem: &str, files: Vec<&String>| {
            problems.extend(files.iter().map(|file| format!("{problem}: {file}")));
        };
        name("listed twice", repeated.into_iter().collect());
        name(
            "listed but not on disk",
            listed.difference(&on_disk).copied().collect(),
        );
        name(
            "on disk but not listed",
            on_disk.difference(&listed).copied().collect(),
        );
        problems
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::GoldenManifest;

    fn manifest(web: &[&str], rust: &[&str]) -> GoldenManifest {
        serde_json::from_value(json!({
            "schema": 1,
            "producers": {
                "web-reference-v0": { "files": web },
                "algopal-v2-rust": { "files": rust },
            },
        }))
        .expect("manifest deserializes")
    }

    fn on_disk(files: &[&str]) -> Vec<String> {
        files.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn files_with_one_owner_each_have_no_problems() {
        let manifest = manifest(&["cli/a.json", "risk/b.json.gz"], &["research/c.json"]);
        let files = on_disk(&["research/c.json", "risk/b.json.gz", "cli/a.json"]);
        assert_eq!(manifest.problems(&files), Vec::<String>::new());
    }

    #[test]
    fn unknown_and_missing_files_of_either_producer_are_named() {
        let manifest = manifest(&["cli/a.json", "risk/b.json"], &["research/c.json"]);
        let files = on_disk(&["cli/a.json", "research/d.json"]);
        assert_eq!(
            manifest.problems(&files),
            [
                "listed but not on disk: research/c.json",
                "listed but not on disk: risk/b.json",
                "on disk but not listed: research/d.json",
            ]
        );
    }

    #[test]
    fn a_file_listed_twice_is_named_once() {
        let files = on_disk(&["cli/a.json", "research/c.json"]);
        let two_owners = manifest(&["cli/a.json", "research/c.json"], &["research/c.json"]);
        assert_eq!(
            two_owners.problems(&files),
            ["listed twice: research/c.json"]
        );
        let repeated = manifest(
            &["cli/a.json", "cli/a.json", "cli/a.json"],
            &["research/c.json"],
        );
        assert_eq!(repeated.problems(&files), ["listed twice: cli/a.json"]);
    }

    #[test]
    fn another_schema_or_producer_is_refused() {
        let other_schema: GoldenManifest = serde_json::from_value(json!({
            "schema": 2,
            "producers": {
                "web-reference-v0": { "files": [] },
                "algopal-v2-rust": { "files": [] },
            },
        }))
        .expect("manifest deserializes");
        assert_eq!(other_schema.problems(&[]), ["schema is 2, expected 1"]);

        for producers in [
            json!({ "web-reference-v0": { "files": [] } }),
            json!({
                "web-reference-v0": { "files": [] },
                "algopal-v2-rust": { "files": [] },
                "nobody": { "files": ["research/c.json"] },
            }),
        ] {
            let document = json!({ "schema": 1, "producers": producers });
            assert!(
                serde_json::from_value::<GoldenManifest>(document.clone()).is_err(),
                "{document}"
            );
        }
    }
}
