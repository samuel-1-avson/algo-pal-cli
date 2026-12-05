//! `algopal completions <shell>` (Phase 1).

use clap::{CommandFactory, ValueEnum};
use clap_complete::generate;
use serde_json::json;

use crate::cli::{Cli, CompletionsArgs};
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Generate a completion script for `shell`.
///
/// In human mode the script is written verbatim so it can be redirected into a
/// shell's completion directory; in JSON mode it is returned under `data`.
///
/// # Errors
///
/// Returns a [`CliError`] when the script cannot be written to stdout.
pub fn run(args: &CompletionsArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let mut command = Cli::command();
    let mut script = Vec::new();
    generate(args.shell, &mut command, "algopal", &mut script);

    let shell = args
        .shell
        .to_possible_value()
        .map_or_else(|| "unknown".to_owned(), |value| value.get_name().to_owned());
    let text = String::from_utf8_lossy(&script).into_owned();

    out.raw(&script)?;

    Ok(Outcome::Done {
        data: json!({ "shell": shell, "script": text }),
    })
}
