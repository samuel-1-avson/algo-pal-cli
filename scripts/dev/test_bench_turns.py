#!/usr/bin/env python3
"""Deterministic tests of bench-turns.sh (V-06): old and new code, in turns.

Run: python scripts/dev/test_bench_turns.py

The real script and the real comparator work in a practice repository. Only the
benchmarks are replaced: the stand-in for bench.sh saves invented times in the
format of Criterion, for a computer in a slow or a fast hour. Nothing is
compiled. Stdlib-only and offline; it needs Git and Bash.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
DATA = "fixtures/datasets/btc_1h.json"
BASELINE = "docs/rust-tui/benchmarks/baseline.json"

# `speed.txt` is the code of the practice repository: how long an operation takes.
STAND_IN = """#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
exec "$PRACTICE_PYTHON" -B "$PRACTICE_BENCH" "$1"
"""
MEASURE = """
import json, os, pathlib, sys
sys.path.insert(0, "scripts/dev")
import check_bench_regression as checker

calls = pathlib.Path(os.environ["PRACTICE_CALLS"])
before = calls.read_text().splitlines() if calls.exists() else []
side = "now" if pathlib.Path.cwd() == pathlib.Path(os.environ["PRACTICE_NOW"]) else "before"
entry = {"side": side, "run": sys.argv[1], "target": os.environ["CARGO_TARGET_DIR"]}
calls.write_text("\\n".join([*before, json.dumps(entry)]) + "\\n")
if os.environ.get("PRACTICE_FAILS") == f"{side} {sys.argv[1]}":
    sys.exit("error: the practice benchmark broke")
time = float(pathlib.Path("crates/speed.txt").read_text())
time *= float(os.environ["PRACTICE_HOUR"]) * float(os.environ["PRACTICE_DRIFT"]) ** len(before)
for name, bench in checker.BENCHES.items():
    folder = pathlib.Path(os.environ["CRITERION_HOME"]) / name / sys.argv[1]
    folder.mkdir(parents=True)
    throughput = {"throughput": {"Elements": bench.elements}}
    (folder / "benchmark.json").write_text(json.dumps(throughput))
    sample = {"iters": [1.0] * bench.samples, "times": [time] * bench.samples}
    (folder / "sample.json").write_text(json.dumps(sample))
"""


def bash() -> str:
    """Git's Bash: on Windows, plain `bash` can be the one of WSL."""
    if os.name == "nt":
        for folder in Path(shutil.which("git") or "").resolve().parents:
            if (folder / "bin/bash.exe").is_file():
                return str(folder / "bin/bash.exe")
    return shutil.which("bash") or "bash"


class Turns(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.repo = self.root / "repo"
        self.results = self.root / "results"
        self.calls = self.root / "calls.txt"
        bench = self.root / "measure.py"
        bench.write_text(MEASURE, encoding="utf-8")
        self.environ = {
            **{key: value for key, value in os.environ.items() if key != "BENCH_NOISY_RUNNER"},
            "CARGO_TARGET_DIR": str(self.root / "target"),
            "PRACTICE_PYTHON": sys.executable.replace("\\", "/"),
            "PRACTICE_BENCH": str(bench),
            "PRACTICE_CALLS": str(self.calls),
            "PRACTICE_NOW": str(self.repo),
            "PRACTICE_HOUR": "1.0",
            "PRACTICE_DRIFT": "1.0",
        }
        self.write("crates/speed.txt", "1000")
        self.write(DATA, "[]")
        self.write("Cargo.lock", "")
        self.write("scripts/dev/bench.sh", STAND_IN)
        turns = (SCRIPTS / "bench-turns.sh").read_text(encoding="utf-8")
        self.write("scripts/dev/bench-turns.sh", turns)
        # The largest sample counts would only make these tests slow.
        checker = (SCRIPTS / "check_bench_regression.py").read_text(encoding="utf-8")
        self.write("scripts/dev/check_bench_regression.py", checker.replace("100_000", "100"))
        self.git("init", "--quiet")
        self.commit()
        self.write_baseline()

    def write(self, name: str, text: str) -> None:
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")

    def git(self, *arguments: str) -> str:
        who = ("-c", "user.name=practice", "-c", "user.email=practice@example.invalid")
        settings = (*who, "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false")
        command = ("git", *settings, *arguments)
        done = subprocess.run(command, cwd=self.repo, capture_output=True, text=True, check=True)
        return done.stdout.strip()

    def commit(self) -> None:
        self.git("add", "--all")
        self.git("commit", "--quiet", "--message", "practice")

    def write_baseline(self) -> None:
        """The reviewed record: the committed code, measured in a quiet hour."""
        once = {"p50": 1000.0, "p95": 1000.0, "p99": 1000.0}
        script = self.repo / "scripts/dev/check_bench_regression.py"
        sizes = subprocess.run(
            [
                sys.executable,
                "-B",
                "-c",
                "import json, check_bench_regression as c, hashlib;"
                "print(json.dumps([c.this_runner(), hashlib.sha256(b'[]').hexdigest(),"
                " {k: [b.elements, b.samples, b.fixture] for k, b in c.BENCHES.items()}]))",
            ],
            cwd=script.parent,
            capture_output=True,
            text=True,
            check=True,
        )
        runner, digest, benches = json.loads(sizes.stdout)
        record = {
            "schema": "algopal-bench/1",
            "measuredAt": "2026-01-01T00:00:00Z",
            "revision": self.git("rev-parse", "HEAD"),
            "uncommittedCode": False,
            "runner": runner,
            "benchmarks": [
                {
                    "id": name,
                    "unit": "ns",
                    "elements": elements,
                    "samples": samples,
                    "warmUpSeconds": 3.0,
                    "fixture": fixture,
                    "fixtureSha256": digest if fixture else None,
                    "runs": [once] * 3,
                }
                for name, (elements, samples, fixture) in benches.items()
            ],
        }
        self.write(BASELINE, json.dumps(record))

    def turns(self, *arguments: str) -> tuple[int, str]:
        done = subprocess.run(
            [bash(), "scripts/dev/bench-turns.sh", "3", self.results.as_posix(), *arguments],
            cwd=self.repo,
            env=self.environ,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        return done.returncode, done.stdout + done.stderr

    def called(self) -> list[dict]:
        return [json.loads(line) for line in self.calls.read_text().splitlines()]

    def test_a_slow_hour_is_no_slower_code(self) -> None:
        # Seen on 2026-12-23: the same code, three hours later, up to 17% slower.
        self.environ.update(PRACTICE_HOUR="1.17", PRACTICE_DRIFT="1.02")
        code, output = self.turns()
        self.assertEqual(code, 0, output)
        self.assertIn("PASS", output)

    def test_a_fast_hour_does_not_hide_slower_code(self) -> None:
        self.environ.update(PRACTICE_HOUR="0.8", PRACTICE_DRIFT="0.98")
        self.write("crates/speed.txt", "1300")
        code, output = self.turns()
        self.assertEqual(code, 1, output)
        self.assertIn("FAIL: risk/pre_trade_check", output)

    def test_the_baseline_revision_and_this_code_take_turns(self) -> None:
        self.turns()
        order = [(call["run"], call["side"]) for call in self.called()]
        runs = ("run1", "run2", "run3")
        self.assertEqual(order, [(run, side) for run in runs for side in ("before", "now")])

    def test_the_two_never_share_a_build_folder(self) -> None:
        # Cargo takes the program of one copy for the program of the other.
        self.turns()
        folders = {call["side"]: call["target"] for call in self.called()}
        self.assertEqual(set(folders), {"before", "now"})
        self.assertNotEqual(Path(folders["before"]), Path(folders["now"]))
        self.assertEqual(Path(folders["now"]), self.root / "target")

    def test_both_records_and_the_verdict_are_kept(self) -> None:
        self.write("crates/speed.txt", "1300")
        code, output = self.turns()
        self.assertEqual(code, 1, output)
        times = {}
        for side in ("before", "now"):
            record = json.loads((self.results / f"{side}.json").read_text(encoding="utf-8"))
            times[side] = record["benchmarks"][0]["runs"][0]["p95"], record["uncommittedCode"]
        self.assertEqual(times, {"before": (1000.0, False), "now": (1300.0, True)})
        self.assertIn("SLOWER", (self.results / "check.log").read_text(encoding="utf-8"))

    def test_an_option_reaches_the_comparison(self) -> None:
        self.write("crates/speed.txt", "1200")
        code, output = self.turns("--max-pct", "25")
        self.assertEqual(code, 0, output)

    def test_a_benchmark_that_breaks_is_no_verdict(self) -> None:
        for side in ("before", "now"):
            with self.subTest(side):
                self.environ["PRACTICE_FAILS"] = f"{side} run2"
                self.results = self.root / f"results-{side}"
                code, output = self.turns()
                self.assertEqual(code, 2, output)
                self.assertIn("the practice benchmark broke", output)
                self.assertNotIn("PASS", output)

    def test_without_a_usable_baseline_there_is_no_verdict(self) -> None:
        for name, text in (("broken", "{"), ("unknown", json.dumps({"revision": "f" * 40}))):
            with self.subTest(name):
                self.write(BASELINE, text)
                self.results = self.root / f"results-{name}"
                code, output = self.turns()
                self.assertEqual(code, 2, output)
                self.assertFalse(self.calls.exists())

    def test_a_baseline_that_is_no_longer_in_the_history(self) -> None:
        # A squashed merge leaves such a revision behind.
        self.git("commit", "--quiet", "--amend", "--allow-empty", "--message", "squashed")
        code, output = self.turns()
        self.assertEqual(code, 0, output)

    def test_old_results_are_never_mixed_with_new_ones(self) -> None:
        self.results.mkdir()
        (self.results / "now.json").write_text("mine", encoding="utf-8")
        code, output = self.turns()
        self.assertEqual(code, 2, output)
        self.assertEqual((self.results / "now.json").read_text(encoding="utf-8"), "mine")

    def test_the_repository_is_only_read(self) -> None:
        self.write("crates/speed.txt", "1001")
        before = self.git("status", "--porcelain"), self.git("rev-parse", "HEAD")
        code, output = self.turns()
        self.assertEqual(code, 0, output)
        after = self.git("status", "--porcelain"), self.git("rev-parse", "HEAD")
        self.assertEqual(before, after)
        self.assertEqual(self.git("worktree", "list").count("\n"), 0)


if __name__ == "__main__":
    unittest.main()
