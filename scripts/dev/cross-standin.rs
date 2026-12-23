//! Stands in for the C compiler and the archiver of another system, for
//! cross-check.sh only. It compiles nothing: it answers the questions that build
//! scripts ask, and writes an empty file where they expect a result.

use std::{env, fs, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let has = |flag: &str| arguments.iter().any(|argument| argument == flag);
    if has("-E") {
        // The `cc` crate asks this way which compiler it has.
        println!("#pragma message \"gcc\"");
        return ExitCode::SUCCESS;
    }
    if has("--version") || has("-v") {
        println!("gcc 13.0.0 (stand-in, compiles nothing)");
        return ExitCode::SUCCESS;
    }
    let output = match arguments.iter().position(|argument| argument == "-o") {
        Some(at) => arguments.get(at + 1),
        None => arguments.iter().find(|argument| argument.ends_with(".a")),
    };
    let Some(output) = output.filter(|output| *output != "/dev/null" && *output != "-") else {
        return ExitCode::SUCCESS;
    };
    if let Some(folder) = Path::new(output).parent() {
        // If this fails, the next line says why.
        let _ = fs::create_dir_all(folder);
    }
    match fs::write(output, b"") {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cross-standin: {output}: {error}");
            ExitCode::FAILURE
        }
    }
}
