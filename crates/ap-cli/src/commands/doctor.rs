//! `algopal doctor` (Phase 1: version, phase, and a diagnostic stub).

use serde_json::json;

use crate::PHASE;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Phase of the full doctor suite (health, disk, keyring, and IPC checks).
const FULL_DOCTOR_PHASE: u8 = 9;

/// Report the build version, the implemented phase, and the diagnostic stub.
///
/// # Errors
///
/// Returns a [`CliError`] when the report cannot be written to stdout.
pub fn run(out: &mut Output) -> Result<Outcome, CliError> {
    let version = env!("CARGO_PKG_VERSION");

    out.text(&format!("algopal {version}"))?;
    out.text(&format!(
        "phase {PHASE}: ledger store, OMS, risk, daemon (P5b in progress: engine and bots)"
    ))?;
    out.text(&format!(
        "diagnostics: stub (full doctor lands in Phase {FULL_DOCTOR_PHASE})"
    ))?;

    Ok(Outcome::Done {
        data: json!({
            "version": version,
            "phase": PHASE,
            "diagnostics": {
                "status": "stub",
                "availableIn": format!("Phase {FULL_DOCTOR_PHASE}"),
            },
        }),
    })
}
