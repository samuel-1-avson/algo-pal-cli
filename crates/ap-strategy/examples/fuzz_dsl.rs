//! One-hour deterministic mutation fuzz loop for the v1 and v2 DSL parsers.
//!
//! Run with: `cargo run --release -p ap-strategy --example fuzz_dsl`.
//! It exits after 3600 seconds; any panic fails the process.

#![allow(clippy::print_stdout)]

use std::time::{Duration, Instant};

use ap_strategy::dsl::{parse_and_validate_yaml_strategy, v2::parse_dsl_v2};

const BASE: &str = "version: 2\nname: fuzz_seed\nparams:\n  fast: { type: int, default: 20, min: 5, max: 100 }\nuniverse: [BTC]\ntimeframe: 1h\nentry:\n  long:\n    all:\n      - crosses_above(ema(close, $fast), ema(close, 50))\n      - rsi(close, 14) < 70\nexit:\n  any:\n    - rsi(close, 14) > 75\nrisk:\n  stop: { atr_mult: 2.0, atr_len: 14 }\n";
const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_(),.$:[]{} -+*/<>=!\n";

fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

fn main() {
    let deadline = Instant::now() + Duration::from_secs(3_600);
    let mut state = 0x5eed_u64;
    let mut iterations: u64 = 0;
    let mut last_report = Instant::now();

    while Instant::now() < deadline {
        let choice = next(&mut state);
        let mut input = BASE.to_owned();
        let mutations = (choice % 12) + 1;
        for _ in 0..mutations {
            let at = usize::try_from(next(&mut state)).unwrap_or(0) % input.len().max(1);
            let byte = ALPHABET[usize::try_from(next(&mut state)).unwrap_or(0) % ALPHABET.len()];
            if input.is_empty() {
                input.push(char::from(byte));
            } else if next(&mut state).is_multiple_of(3) {
                input.insert(at, char::from(byte));
            } else {
                input.replace_range(at..=at, &char::from(byte).to_string());
            }
        }

        let _ = parse_dsl_v2(&input);
        let _ = parse_and_validate_yaml_strategy(&input);
        iterations += 1;

        if last_report.elapsed() >= Duration::from_secs(60) {
            println!(
                "dsl-fuzz iterations={iterations} remaining_s={}",
                deadline.saturating_duration_since(Instant::now()).as_secs()
            );
            last_report = Instant::now();
        }
    }
    println!("dsl-fuzz completed iterations={iterations}");
}
