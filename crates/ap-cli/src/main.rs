//! Algo Pal command-line entry point.
//!
//! The command tree lands in P1-T06; this placeholder keeps the workspace
//! compiling while the crates are scaffolded.

#![allow(clippy::print_stdout)]

fn main() {
    println!("algopal: workspace scaffold complete; CLI lands in P1-T06.");
}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_is_named_algopal() {
        assert_eq!(env!("CARGO_BIN_NAME"), "algopal");
    }
}
