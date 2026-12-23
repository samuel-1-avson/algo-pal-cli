//! What every hosted workflow keeps to (V-02).
//!
//! While the account is locked (DEC-01) no hosted job runs, so nothing else
//! would notice a broken rule before the day the result is needed.

#![allow(clippy::expect_used)]

use std::path::Path;

use yaml_rust2::{Yaml, YamlLoader};

struct Workflow {
    name: String,
    text: String,
    tree: Yaml,
}

impl Workflow {
    fn all() -> Vec<Self> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
        let mut all: Vec<_> = std::fs::read_dir(folder)
            .expect("the workflow folder reads")
            .map(|entry| {
                let path = entry.expect("a workflow file").path();
                let text = std::fs::read_to_string(&path).expect("a workflow reads");
                let tree = YamlLoader::load_from_str(&text).expect("a workflow is YAML");
                Self {
                    name: path.file_name().expect("a name").display().to_string(),
                    text,
                    tree: tree.into_iter().next().expect("one document"),
                }
            })
            .collect();
        all.sort_by(|left, right| left.name.cmp(&right.name));
        assert!(all.len() >= 4, "only {} workflows found", all.len());
        all
    }

    /// The jobs, each with a name for a message.
    fn jobs(&self) -> impl Iterator<Item = (String, &Yaml)> {
        let jobs = self.tree["jobs"].as_hash().expect("jobs");
        jobs.iter().map(|(id, job)| {
            (
                format!("{}: {}", self.name, id.as_str().expect("an id")),
                job,
            )
        })
    }
}

/// The steps of `job` that use the action `name`; all actions for an empty name.
fn uses<'a>(job: &'a Yaml, name: &'a str) -> impl Iterator<Item = &'a Yaml> {
    let steps = job["steps"].as_vec().expect("steps");
    steps.iter().filter(move |step| {
        step["uses"]
            .as_str()
            .is_some_and(|uses| uses.starts_with(name))
    })
}

/// A tag can be moved to other code; a commit cannot. The comment names the
/// release, because nobody can read that from 40 digits.
#[test]
fn every_action_is_pinned_to_one_commit() {
    for workflow in Workflow::all() {
        let lines: Vec<_> = workflow
            .text
            .lines()
            .filter_map(|line| line.trim_start_matches([' ', '-']).strip_prefix("uses: "))
            .collect();
        let steps: usize = workflow.jobs().map(|(_, job)| uses(job, "").count()).sum();
        assert_eq!(lines.len(), steps, "{}", workflow.name);
        for line in lines {
            let (action, release) = line.split_once(" # ").unwrap_or((line, ""));
            let (_, commit) = action.split_once('@').unwrap_or((action, ""));
            assert!(
                commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{}: not pinned to a commit: {line}",
                workflow.name
            );
            assert!(
                !release.is_empty(),
                "{}: which release? {line}",
                workflow.name
            );
        }
    }
}

#[test]
fn a_job_can_only_read_and_keeps_no_token() {
    for workflow in Workflow::all() {
        let rights = workflow.tree["permissions"].as_hash().expect("permissions");
        let rights: Vec<_> = rights
            .iter()
            .map(|(what, right)| (what.as_str(), right.as_str()))
            .collect();
        assert_eq!(
            rights,
            [(Some("contents"), Some("read"))],
            "{}",
            workflow.name
        );
        for (name, job) in workflow.jobs() {
            assert!(
                job["permissions"].is_badvalue(),
                "{name} has its own rights"
            );
            for step in uses(job, "actions/checkout@") {
                let kept = step["with"]["persist-credentials"].as_bool();
                assert_eq!(kept, Some(false), "{name} leaves its token in .git/config");
            }
        }
    }
}

#[test]
fn a_job_has_an_end_and_never_stops_its_neighbours() {
    for workflow in Workflow::all() {
        for (name, job) in workflow.jobs() {
            assert!(
                job["timeout-minutes"].as_i64().is_some(),
                "{name} has no end"
            );
            if !job["strategy"]["matrix"].is_badvalue() {
                let stops = job["strategy"]["fail-fast"].as_bool();
                assert_eq!(stops, Some(false), "{name}: one failure hides the others");
            }
        }
    }
}

/// The result of a system is its stamp and its logs, above all after a failure.
#[test]
fn all_three_systems_keep_their_results() {
    let all = Workflow::all();
    let rust = all.iter().find(|flow| flow.name == "rust-ci.yml");
    let job = &rust.expect("rust-ci.yml").tree["jobs"]["check"];
    let systems: Vec<_> = job["strategy"]["matrix"]["os"]
        .as_vec()
        .expect("systems")
        .iter()
        .filter_map(Yaml::as_str)
        .collect();
    assert_eq!(systems, ["ubuntu-latest", "macos-latest", "windows-latest"]);

    let keeps: Vec<_> = uses(job, "actions/upload-artifact@").collect();
    assert_eq!(keeps.len(), 1);
    assert_eq!(keeps[0]["if"].as_str(), Some("always()"));
    let kept = keeps[0]["with"]["path"].as_str().expect("a path");
    let folder = "${{ runner.temp }}/algopal-preflight";
    for part in ["preflight-stamp.json", "logs/"] {
        assert!(kept.contains(&format!("{folder}/{part}")), "{part}: {kept}");
    }
    // The gate must write to the folder that is kept, on every system.
    let gates: Vec<_> = job["steps"]
        .as_vec()
        .expect("steps")
        .iter()
        .filter(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("dev/preflight."))
        })
        .collect();
    assert_eq!(gates.len(), 2, "one for Windows, one for the others");
    for gate in gates {
        assert_eq!(
            gate["env"]["ALGOPAL_PREFLIGHT_SANDBOX"].as_str(),
            Some(folder)
        );
    }
}
