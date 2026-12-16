#!/usr/bin/env python3
"""T-06 mutation-check & §2.2 coverage verifier for Algo Pal money-path proptests.

Proves two things required by Plan v2 `T-06`:
1. All 17 money-path `pub fn` listed in §2.2 are directly called by the
   `crates/*/tests/proptest_invariants.rs` suites.
2. Each core invariant fails (mutant KILLED) when its production guard is
   broken by a surgical single-line mutation, with byte-for-byte restoration
   verified via SHA-256 in a `try/finally` block.

Usage:
    python scripts/dev/verify_proptest_mutations.py          # run full check
    python scripts/dev/verify_proptest_mutations.py --dry-run
    python scripts/dev/verify_proptest_mutations.py --json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[2]


@dataclass(frozen=True)
class Mutant:
    id: str
    invariant: str
    file: str
    old: str
    new: str
    crate: str
    test_filter: str


MUTANTS: tuple[Mutant, ...] = (
    Mutant(
        id="M1-risk-limit",
        invariant="No accepted order breaches risk limits",
        file="crates/ap-risk/src/eval.rs",
        old="    Outcome::new(\n        facts.opening_notional <= limit,",
        new="    Outcome::new(\n        true,",
        crate="ap-risk",
        test_filter="proptest_no_accepted_order_breaches_risk_limits",
    ),
    Mutant(
        id="M2-kill-switch",
        invariant="Kill switch blocks new risk idempotently",
        file="crates/ap-risk/src/kill.rs",
        old="        KillSwitchOutcome {\n            action: KillSwitchAction::BlockNewRisk,\n            passed: false,",
        new="        KillSwitchOutcome {\n            action: KillSwitchAction::BlockNewRisk,\n            passed: true,",
        crate="ap-risk",
        test_filter="proptest_kill_switch_levels_are_idempotent_and_block_risk_increasing_orders",
    ),
    Mutant(
        id="M3-utc-day-roll",
        invariant="UTC day roll never double-counts",
        file="crates/ap-risk/src/day_roll.rs",
        old="    let rolled = last_rolled.is_none_or(|last| trading_day > last);",
        new="    let rolled = last_rolled.is_none_or(|last| trading_day >= last);",
        crate="ap-risk",
        test_filter="proptest_utc_day_roll_never_double_counts_or_rolls_backwards",
    ),
    Mutant(
        id="M4-equity-conservation",
        invariant="Equity conserved across closed round trips",
        file="crates/ap-store/src/projection/fold.rs",
        old='        book.cash = calc.sub(book.cash, amount, "book cash")?;\n        book.fees = calc.add(book.fees, amount, "book fees")?;',
        new='        book.cash = calc.add(book.cash, amount, "book cash")?;\n        book.fees = calc.add(book.fees, amount, "book fees")?;',
        crate="ap-store",
        test_filter="proptest_equity_conserved_across_closed_round_trips_long_and_short",
    ),
    Mutant(
        id="M5-backtest-accounting",
        invariant="Backtest equity conservation & no-lookahead",
        file="crates/ap-backtest/src/sim.rs",
        old="        let net_pnl = gross_pnl - fees;",
        new="        let net_pnl = gross_pnl;",
        crate="ap-backtest",
        test_filter="proptest_backtest_no_lookahead_and_equity_conserved_with_annualization",
    ),
)

# Exact 17 money-path `pub fn` listed in Plan v2 §2.2 (line 112).
SECTION_2_2_FNS: tuple[tuple[str, str], ...] = (
    ("crates/ap-core/tests/proptest_invariants.rs", ".is_whole_lots("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".slice_qty("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".latest("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".received_at("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".level_qty("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".accepts_at("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".cancels_at("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".set_kill_switch_because("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".refresh_marks("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".drain_events("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".snapshot_error("),
    ("crates/ap-oms/tests/proptest_invariants.rs", ".effective_policy("),
    ("crates/ap-store/tests/proptest_invariants.rs", ".append_after("),
    ("crates/ap-backtest/tests/proptest_invariants.rs", ".closed("),
    ("crates/ap-backtest/tests/proptest_invariants.rs", "robust_score("),
    ("crates/ap-backtest/tests/proptest_invariants.rs", "run_walk_forward_validation_with("),
    ("crates/ap-backtest/tests/proptest_invariants.rs", "run_historical_backtest_with("),
)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def verify_section_2_2_coverage() -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    cache: dict[str, str] = {}
    for rel_path, token in SECTION_2_2_FNS:
        if rel_path not in cache:
            full = REPO_ROOT / rel_path
            cache[rel_path] = full.read_text(encoding="utf-8") if full.exists() else ""
        found = token in cache[rel_path]
        results.append({"file": rel_path, "token": token, "covered": found})
    return results


def build_cargo_env() -> dict[str, str]:
    env = os.environ.copy()
    cargo_bin = str(Path.home() / ".cargo" / "bin")
    path_parts = [cargo_bin]
    if env.get("PATH"):
        path_parts.append(env["PATH"])
    env["PATH"] = os.pathsep.join(path_parts)
    if "CARGO_TARGET_DIR" not in env:
        default_target = Path.home() / ".cargo-target" / "algopal"
        if default_target.exists():
            env["CARGO_TARGET_DIR"] = str(default_target)
    return env


def run_mutant(mutant: Mutant, dry_run: bool, env: dict[str, str]) -> dict[str, object]:
    target = REPO_ROOT / mutant.file
    original_bytes = target.read_bytes()
    original_hash = sha256_bytes(original_bytes)
    text = original_bytes.decode("utf-8")
    count = text.count(mutant.old)
    if count != 1:
        return {
            "id": mutant.id,
            "invariant": mutant.invariant,
            "status": "ERROR",
            "reason": f"anchor count={count} (expected 1) in {mutant.file}",
        }

    if dry_run:
        return {
            "id": mutant.id,
            "invariant": mutant.invariant,
            "status": "ANCHOR_OK",
            "file": mutant.file,
            "crate": mutant.crate,
            "test_filter": mutant.test_filter,
        }

    mutated = text.replace(mutant.old, mutant.new, 1)
    try:
        # Preserve original line endings cleanly.
        target.write_bytes(mutated.encode("utf-8"))
        cmd = [
            "cargo",
            "nextest",
            "run",
            "-p",
            mutant.crate,
            "--",
            mutant.test_filter,
        ]
        proc = subprocess.run(
            cmd,
            cwd=str(REPO_ROOT),
            env=env,
            capture_output=True,
            text=True,
            timeout=180,
            check=False,
        )
        combined = (proc.stdout or "") + "\n" + (proc.stderr or "")
        # Compilation error must NOT count as a killed mutant; verify nextest ran a test.
        ran_test = ("FAIL [" in combined) or ("Test failed:" in combined)
        killed = proc.returncode != 0 and ran_test
        snippet = ""
        for line in combined.splitlines():
            if "Test failed:" in line or "seed=" in line or "FAIL [" in line:
                snippet = line.strip()
                break
        return {
            "id": mutant.id,
            "invariant": mutant.invariant,
            "status": "KILLED" if killed else "SURVIVED",
            "exit_code": proc.returncode,
            "ran_test": ran_test,
            "evidence": snippet,
        }
    finally:
        target.write_bytes(original_bytes)
        restored_hash = sha256_bytes(target.read_bytes())
        if restored_hash != original_hash:
            raise RuntimeError(f"Failed to restore {mutant.file} byte-for-byte!")


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify T-06 proptest mutations and §2.2 coverage.")
    parser.add_argument("--dry-run", action="store_true", help="Check anchors and coverage without mutating files.")
    parser.add_argument("--json", action="store_true", help="Emit JSON summary.")
    args = parser.parse_args()

    coverage = verify_section_2_2_coverage()
    missing_cov = [c for c in coverage if not c["covered"]]

    env = build_cargo_env()
    mutant_results = [run_mutant(m, args.dry_run, env) for m in MUTANTS]

    expected_ok = "ANCHOR_OK" if args.dry_run else "KILLED"
    failed_mutants = [r for r in mutant_results if r["status"] != expected_ok]

    report = {
        "dry_run": args.dry_run,
        "section_2_2_covered": len(coverage) - len(missing_cov),
        "section_2_2_total": len(coverage),
        "missing_coverage": missing_cov,
        "mutants_checked": len(mutant_results),
        "mutants_killed": sum(1 for r in mutant_results if r["status"] == "KILLED"),
        "mutants": mutant_results,
        "ok": (not missing_cov) and (not failed_mutants),
    }

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"Section 2.2 direct coverage: {report['section_2_2_covered']}/{report['section_2_2_total']}")
        for m in missing_cov:
            print(f"  MISSING: {m['file']} -> {m['token']}")
        print(f"Mutation checks ({'dry-run' if args.dry_run else 'live'}):")
        for r in mutant_results:
            ev = f" | {r.get('evidence', '')}" if r.get("evidence") else ""
            print(f"  [{r['status']:9s}] {r['id']} ({r['invariant']}){ev}")

    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
