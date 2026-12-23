#!/usr/bin/env python3
"""Tests of `check_bench_regression.py` (V-06).

Usage:
    python scripts/dev/test_check_bench_regression.py

Stdlib-only and offline. Every case is a small practice tree with made-up times,
so no benchmark runs and nothing depends on the speed of this computer.
"""

from __future__ import annotations

import contextlib
import copy
import io
import json
import os
import sys
import tempfile
import unittest
from datetime import datetime, timedelta
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_bench_regression as checker  # noqa: E402

BENCHES = {
    "risk/check": checker.Bench(elements=1, samples=100, budget_ms=0.2),
    "backtest/long": checker.Bench(elements=10, samples=100, fixture="fixtures/datasets/btc.json"),
}
RUNNER = {
    "os": "windows",
    "osVersion": "11",
    "arch": "x86_64",
    "cpu": "Test CPU 9000",
    "logicalCpus": 8,
    "power": "mains",
    "toolchain": "rustc 1.98.1",
}
REVISION = {"revision": "a" * 40, "uncommittedCode": False}
# 100 samples whose p50, p95 and p99 are 50, 95 and 99 microseconds.
EVEN = [1_000.0 * step for step in range(1, 101)]


class Case(unittest.TestCase):
    """A practice repository, a Criterion folder and the checker's answers."""

    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.repo = self.root / "repo"
        self.criterion = self.root / "criterion"
        self.baseline = self.repo / "docs/rust-tui/benchmarks/baseline.json"
        for name in ("crates/ap-x/src/lib.rs", "Cargo.lock", "fixtures/datasets/btc.json"):
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("old", encoding="utf-8")
            os.utime(path, (1_000, 1_000))
        self.runner = dict(RUNNER)
        self.revision = dict(REVISION)
        self.environ: dict[str, str] = {}

    def sample(self, bench: str, run: str = "pr", times=EVEN, iters=None, elements=None) -> Path:
        """Writes what Criterion writes for one benchmark of one run."""
        folder = self.criterion / bench / run
        folder.mkdir(parents=True, exist_ok=True)
        size = BENCHES[bench].elements if elements is None and bench in BENCHES else elements
        (folder / "benchmark.json").write_text(
            json.dumps({"full_id": bench, "throughput": {"Elements": size}}), encoding="utf-8"
        )
        counts = [1.0] * len(times) if iters is None else iters
        path = folder / "sample.json"
        path.write_text(
            json.dumps({"sampling_mode": "Flat", "iters": counts, "times": times}),
            encoding="utf-8",
        )
        return path

    def samples(self, runs=("pr",), factor: float = 1.0) -> None:
        for run in runs:
            for bench in BENCHES:
                self.sample(bench, run, [time * factor for time in EVEN])

    def check(self, *arguments: str) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            code = checker.main(
                ["--criterion", str(self.criterion), *arguments],
                benches=BENCHES,
                repo=self.repo,
                runner=self.runner,
                revision=self.revision,
                environ=self.environ,
            )
        return code, output.getvalue()

    def record(self, factor: float = 1.0) -> dict:
        """A valid record, as `--write` makes it."""
        path = self.root / f"record-{factor}-{len(list(self.root.iterdir()))}.json"
        self.samples(factor=factor)
        code, output = self.check("--collect", "--write", str(path))
        self.assertEqual(code, 0, output)
        return json.loads(path.read_text(encoding="utf-8"))

    def save_baseline(self, record) -> None:
        self.baseline.parent.mkdir(parents=True, exist_ok=True)
        text = record if isinstance(record, str) else json.dumps(record)
        self.baseline.write_text(text, encoding="utf-8")

    def refused(self, *words: str, arguments=()) -> str:
        """The comparison was not made, and the answer says why."""
        code, output = self.check(*arguments)
        self.assertEqual(code, 2, output)
        for word in words:
            self.assertIn(word, output)
        self.assertNotIn("PASS", output)
        return output


class Limits(Case):
    def test_the_same_times_pass(self) -> None:
        self.save_baseline(self.record())
        code, output = self.check()
        self.assertEqual(code, 0, output)
        self.assertIn("PASS", output)

    def test_faster_passes(self) -> None:
        self.save_baseline(self.record())
        self.samples(factor=0.5)
        code, output = self.check()
        self.assertEqual(code, 0, output)
        self.assertIn("-50.0%", output)

    def test_exactly_ten_percent_slower_passes(self) -> None:
        baseline = self.record()
        candidate = copy.deepcopy(baseline)
        for bench in candidate["benchmarks"]:
            bench["runs"] = [{name: value * 11 / 10 for name, value in bench["runs"][0].items()}]
        self.save_baseline(baseline)
        path = self.root / "candidate.json"
        path.write_text(json.dumps(candidate), encoding="utf-8")
        code, output = self.check("--candidate", str(path), "--max-pct", "10")
        self.assertEqual(code, 0, output)
        self.assertIn("+10.0%", output)

    def test_a_little_more_than_ten_percent_fails(self) -> None:
        self.save_baseline(self.record())
        slow = list(EVEN)
        slow[94:] = [104_501.0] * 6  # p95 was 95,000 ns; the limit is 104,500
        self.sample("backtest/long", times=slow)
        code, output = self.check("--max-pct", "10")
        self.assertEqual(code, 1, output)
        self.assertIn("backtest/long", output)
        self.assertIn("SLOWER", output)
        self.assertNotIn("PASS", output)

    def test_only_a_slower_p95_fails_not_a_slower_middle(self) -> None:
        self.save_baseline(self.record())
        self.sample("backtest/long", times=[90_000.0] * 95 + [95_000.0] * 5)
        code, output = self.check()
        self.assertEqual(code, 0, output)

    def test_a_deliberate_slowdown_of_fifteen_percent_fails(self) -> None:
        self.save_baseline(self.record())
        self.samples(factor=1.15)
        code, output = self.check()
        self.assertEqual(code, 1, output)
        self.assertIn("+15.0%", output)


class Repetitions(Case):
    """Of several runs, the quietest and the middle one must both be slower."""

    RUNS = ("run1", "run2", "run3")

    def setUp(self) -> None:
        super().setUp()
        self.samples(self.RUNS)
        path = self.root / "three.json"
        code, output = self.check("--collect", "--runs", ",".join(self.RUNS), "--write", str(path))
        self.assertEqual(code, 0, output)
        self.save_baseline(path.read_text(encoding="utf-8"))

    def test_a_disturbed_run_is_no_regression(self) -> None:
        self.samples(("run1", "run3"), factor=1.5)
        code, output = self.check("--runs", ",".join(self.RUNS))
        self.assertEqual(code, 0, output)

    def test_one_lucky_run_in_the_baseline_is_no_regression(self) -> None:
        record = json.loads(self.baseline.read_text(encoding="utf-8"))
        for bench in record["benchmarks"]:
            bench["runs"][1] = {name: value * 0.8 for name, value in bench["runs"][1].items()}
        self.save_baseline(record)
        code, output = self.check("--runs", ",".join(self.RUNS))
        self.assertEqual(code, 0, output)

    def test_slower_in_every_run_is_a_regression(self) -> None:
        self.samples(self.RUNS, factor=1.15)
        self.samples(("run2",), factor=1.12)
        code, output = self.check("--runs", ",".join(self.RUNS))
        self.assertEqual(code, 1, output)
        self.assertIn("+12.0%", output)

    def test_another_number_of_runs_is_refused(self) -> None:
        self.refused("runs", "3", "2", arguments=("--runs", "run1,run2"))

    def test_the_same_run_twice_is_refused(self) -> None:
        self.refused("run1", arguments=("--runs", "run1,run1,run2"))


class Budgets(Case):
    def test_a_budget_holds_even_if_the_baseline_was_over_it_too(self) -> None:
        self.save_baseline(self.record())
        self.sample("risk/check", times=[200_001.0] * 100)
        record = self.root / "slow.json"
        code, output = self.check("--collect", "--write", str(record))
        self.assertEqual(code, 1, output)
        self.assertIn("OVER BUDGET", output)
        self.save_baseline(record.read_text(encoding="utf-8"))
        code, output = self.check()
        self.assertEqual(code, 1, output)
        self.assertIn("OVER BUDGET", output)

    def test_the_middle_run_counts_and_the_worst_one_is_shown(self) -> None:
        runs = ("run1", "run2", "run3")
        self.samples(runs)
        self.sample("risk/check", "run1", times=[300_000.0] * 100)
        code, output = self.check("--collect", "--runs", ",".join(runs))
        self.assertEqual(code, 0, output)
        self.assertIn("0.3000", output)
        self.sample("risk/check", "run2", times=[250_000.0] * 100)
        code, output = self.check("--collect", "--runs", ",".join(runs))
        self.assertEqual(code, 1, output)
        self.assertIn("OVER BUDGET", output)

    def test_exactly_the_budget_passes(self) -> None:
        self.samples()
        self.sample("risk/check", times=[200_000.0] * 100)
        code, output = self.check("--collect")
        self.assertEqual(code, 0, output)

    def test_what_is_not_measured_is_named(self) -> None:
        self.samples()
        _, output = self.check("--collect")
        self.assertIn("Not measured here", output)


class Comparable(Case):
    """Numbers that do not belong together are refused, never passed."""

    def test_no_baseline(self) -> None:
        self.samples()
        self.refused("baseline.json")

    def test_a_benchmark_that_did_not_run(self) -> None:
        self.save_baseline(self.record())
        (self.criterion / "risk/check/pr/sample.json").unlink()
        self.refused("risk/check", "pr")

    def test_a_benchmark_that_is_missing_in_the_baseline(self) -> None:
        record = self.record()
        record["benchmarks"] = record["benchmarks"][:1]
        self.save_baseline(record)
        self.refused("backtest/long")

    def test_a_benchmark_that_nobody_expects(self) -> None:
        self.save_baseline(self.record())
        self.sample("risk/new", elements=1)
        self.refused("risk/new")

    def test_samples_from_before_the_last_change_of_the_code(self) -> None:
        self.save_baseline(self.record())
        code_file = self.repo / "crates/ap-x/src/lib.rs"
        now = os.stat(self.criterion / "risk/check/pr/sample.json").st_mtime
        os.utime(code_file, (now + 5, now + 5))
        self.refused("risk/check", "older than", "lib.rs")

    def test_another_computer(self) -> None:
        for name, value in (("cpu", "Other CPU"), ("os", "linux"), ("logicalCpus", 4)):
            with self.subTest(name):
                self.runner = dict(RUNNER)
                self.save_baseline(self.record())
                self.runner[name] = value
                self.refused("Test CPU 9000" if name == "cpu" else str(value))

    def test_battery_against_mains_power(self) -> None:
        self.save_baseline(self.record())
        self.runner["power"] = "battery"
        self.refused("battery", "mains")

    def test_another_toolchain_is_only_a_note(self) -> None:
        self.save_baseline(self.record())
        self.runner["toolchain"] = "rustc 1.99.0"
        code, output = self.check()
        self.assertEqual(code, 0, output)
        self.assertIn("rustc 1.99.0", output)

    def test_measured_hours_apart_is_a_note(self) -> None:
        # The same code was up to 17% slower three hours later (D-192).
        for hours, noted in ((0.9, False), (3.0, True), (-3.0, True)):
            with self.subTest(hours):
                record = self.record()
                moment = datetime.fromisoformat(record["measuredAt"]) - timedelta(hours=hours)
                record["measuredAt"] = moment.strftime("%Y-%m-%dT%H:%M:%SZ")
                self.save_baseline(record)
                code, output = self.check()
                self.assertEqual(code, 0, output)
                self.assertEqual("bench-turns.sh" in output, noted, output)
                self.assertEqual("3.0 hours apart" in output, noted, output)

    def test_another_workload(self) -> None:
        record = self.record()
        for name, value in (
            ("elements", 11),
            ("samples", 50),
            ("fixtureSha256", "0" * 64),
            ("warmUpSeconds", 1.0),
        ):
            with self.subTest(name):
                changed = copy.deepcopy(record)
                for bench in changed["benchmarks"]:
                    if bench["id"] == "backtest/long":
                        self.assertIn(name, bench)
                        bench[name] = value
                self.save_baseline(changed)
                self.refused("backtest/long", name)

    def test_a_size_that_the_bench_did_not_have(self) -> None:
        self.save_baseline(self.record())
        self.sample("backtest/long", elements=3)
        self.refused("backtest/long", "3")

    def test_a_baseline_of_code_that_was_never_committed(self) -> None:
        record = self.record()
        record["uncommittedCode"] = True
        self.save_baseline(record)
        self.refused("not committed")


class Malformed(Case):
    def test_broken_records(self) -> None:
        good = self.record()

        def change(**fields) -> dict:
            return {**copy.deepcopy(good), **fields}

        def bench(**fields) -> dict:
            record = copy.deepcopy(good)
            record["benchmarks"][0].update(fields)
            return record

        def p95(value) -> dict:
            return bench(runs=[{"p50": 1.0, "p95": value, "p99": 200_000.0}])

        cases = {
            "not JSON": "{",
            "not a record": "[]",
            "another schema": change(schema="algopal-bench/2"),
            "no schema": {key: value for key, value in good.items() if key != "schema"},
            "no runner": change(runner=None),
            "no revision": change(revision=""),
            "no time": change(measuredAt=None),
            "a time that is none": change(measuredAt="yesterday"),
            "a time without a zone": change(measuredAt="2026-12-23T10:00:00"),
            "no benchmarks": change(benchmarks=[]),
            "a unit that is not nanoseconds": bench(unit="ms"),
            "no samples": bench(samples=0),
            "no runs": bench(runs=[]),
            "zero": p95(0),
            "negative": p95(-1.0),
            "infinite": p95(float("inf")),
            "not a number": p95(float("nan")),
            "a text": p95("95"),
            "percentiles that fall": p95(300_000.0),
            "the same benchmark twice": change(benchmarks=good["benchmarks"] * 2),
        }
        for name, record in cases.items():
            with self.subTest(name):
                self.save_baseline(record)
                self.refused("baseline.json")

    def test_broken_samples(self) -> None:
        self.save_baseline(self.record())
        cases = {
            "no samples": ([], []),
            "too few samples": (EVEN[:50], None),
            "zero": ([0.0, *EVEN[1:]], None),
            "infinite": ([float("inf"), *EVEN[1:]], None),
            "not a number": ([float("nan"), *EVEN[1:]], None),
            "unequal lists": (EVEN, [1.0] * 99),
        }
        for name, (times, iters) in cases.items():
            with self.subTest(name):
                self.sample("risk/check", times=times, iters=iters)
                self.refused("risk/check")
        with self.subTest("not JSON"):
            self.sample("risk/check").write_text("{", encoding="utf-8")
            self.refused("risk/check")

    def test_averages_are_not_operations(self) -> None:
        self.save_baseline(self.record())
        self.sample("risk/check", iters=[8.0] * 100)
        self.refused("risk/check", "average")


class Records(Case):
    def test_percentiles_are_those_of_the_samples(self) -> None:
        record = self.record()
        self.assertEqual(record["schema"], "algopal-bench/1")
        self.assertEqual(record["revision"], "a" * 40)
        self.assertEqual(record["runner"], RUNNER)
        bench = next(item for item in record["benchmarks"] if item["id"] == "backtest/long")
        self.assertEqual(bench["runs"], [{"p50": 50_000.0, "p95": 95_000.0, "p99": 99_000.0}])
        self.assertEqual(bench["unit"], "ns")
        self.assertEqual(bench["samples"], 100)
        self.assertEqual(bench["elements"], 10)
        self.assertEqual(len(bench["fixtureSha256"]), 64)

    def test_a_missing_dataset_is_refused(self) -> None:
        self.save_baseline(self.record())
        (self.repo / "fixtures/datasets/btc.json").unlink()
        self.refused("btc.json")

    def test_a_run_that_is_missing_is_refused(self) -> None:
        self.save_baseline(self.record())
        self.samples(runs=("run1", "run2"))
        self.refused("run3", arguments=("--runs", "run1,run2,run3"))

    def test_a_record_never_replaces_a_file(self) -> None:
        record = self.record()
        self.save_baseline(record)
        before = self.baseline.read_bytes()
        self.samples(factor=0.5)
        self.refused("already exists", arguments=("--write", str(self.baseline)))
        self.assertEqual(self.baseline.read_bytes(), before)

    def test_a_mistake_in_the_command_is_no_regression(self) -> None:
        self.save_baseline(self.record())
        self.refused(arguments=("--write", str(self.root / "missing" / "record.json")))
        with self.assertRaises(SystemExit) as stopped:
            self.check("--max-pct", "ten")
        self.assertEqual(stopped.exception.code, 2)

    def test_a_failed_check_keeps_the_numbers(self) -> None:
        self.save_baseline(self.record())
        self.samples(factor=2.0)
        path = self.root / "failed.json"
        code, _ = self.check("--write", str(path))
        self.assertEqual(code, 1)
        runs = json.loads(path.read_text(encoding="utf-8"))["benchmarks"][0]["runs"]
        self.assertEqual(runs[0]["p95"], 190_000.0)


class NoisyRunner(Case):
    def test_a_declared_noisy_runner_only_warns_and_says_why(self) -> None:
        self.save_baseline(self.record())
        self.samples(factor=1.5)
        self.environ["BENCH_NOISY_RUNNER"] = "shared machine"
        code, output = self.check()
        self.assertEqual(code, 0, output)
        self.assertIn("WARNING", output)
        self.assertIn("shared machine", output)
        self.assertNotIn("PASS", output)

    def test_an_empty_reason_is_no_reason(self) -> None:
        self.save_baseline(self.record())
        self.samples(factor=1.5)
        self.environ["BENCH_NOISY_RUNNER"] = "  "
        code, output = self.check()
        self.assertEqual(code, 1, output)

    def test_missing_numbers_are_no_noise(self) -> None:
        self.save_baseline(self.record())
        (self.criterion / "risk/check/pr/sample.json").unlink()
        self.environ["BENCH_NOISY_RUNNER"] = "shared machine"
        self.refused("risk/check")


if __name__ == "__main__":
    unittest.main()
