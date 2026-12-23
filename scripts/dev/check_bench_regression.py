#!/usr/bin/env python3
"""Compares the speed of this code with the reviewed baseline (V-06).

Usage:
    python scripts/dev/check_bench_regression.py [--max-pct 10] [--runs pr]

It reads what Criterion saved (`cargo bench ... -- --save-baseline <run>`) and
compares it with `docs/rust-tui/benchmarks/baseline.json`, or with another record.
A computer is not equally fast every hour, so `bench-turns.sh` measures the
baseline revision again and gives this script that record. How to measure, and
how to change the baseline, is in the README next to the baseline.

Exit codes:
    0  no benchmark is slower than allowed, and all budgets hold
    1  a benchmark is slower than allowed, or over its budget
    2  the numbers cannot be compared: one is missing, old, broken, or from
       another computer or workload

A noisy computer can be declared with BENCH_NOISY_RUNNER=<reason>. Code 1 then
becomes a warning with that reason. Code 2 stays. Stdlib-only and offline.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import statistics
import subprocess
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from fractions import Fraction
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCHEMA = "algopal-bench/1"
BASELINE = "docs/rust-tui/benchmarks/baseline.json"
# Criterion's default. It does not save the value, so the benches keep it.
WARM_UP_SECONDS = 3.0
SHARES = {"p50": 50, "p95": 95, "p99": 99}
BTC = "fixtures/datasets/btc_1h.json"


@dataclass(frozen=True)
class Bench:
    """What a benchmark has to have measured to count."""

    elements: int  # the size of one operation, as the bench tells Criterion
    samples: int  # operations timed in one run, each one on its own
    fixture: str | None = None  # the frozen data it reads
    budget_ms: float | None = None  # limit for p95, from plan v2 section 10.4


BENCHES = {
    "append_scaling/1000": Bench(1, 5_000),
    "append_scaling/100000": Bench(1, 5_000, budget_ms=2.0),
    "risk/pre_trade_check": Bench(1, 100_000, budget_ms=0.1),
    "backtest/ema_3000": Bench(3_000, 300, BTC),
    "backtest/ema_10000": Bench(10_000, 200, BTC, budget_ms=150.0),
    "cpcv/6_groups_2_test_5000": Bench(5_000, 30, BTC, budget_ms=3_000.0),
    "indicators/sma_20_3000": Bench(3_000, 100_000, BTC),
    "indicators/ema_20_3000": Bench(3_000, 100_000, BTC),
    "indicators/rsi_14_3000": Bench(3_000, 100_000, BTC),
    "tui_frame/80x24": Bench(80 * 24, 3_000, BTC, budget_ms=16.0),
    "tui_frame/200x60": Bench(200 * 60, 3_000, BTC, budget_ms=16.0),
}
NOT_MEASURED = (
    "Not measured here: the time and memory limits of a history query (enforced"
    " while it runs, `T-07a`) and the memory of a daemon over seven days (`B-79`)."
)


class Incomparable(Exception):
    """The numbers cannot be compared; the text says why."""


# ---------------------------------------------------------------- this computer


def cpu_name() -> str:
    system = platform.system()
    if system == "Windows":
        import winreg

        path = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path) as key:
            return str(winreg.QueryValueEx(key, "ProcessorNameString")[0]).strip()
    if system == "Darwin":
        return output_of("sysctl", "-n", "machdep.cpu.brand_string")
    for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
        if line.startswith("model name"):
            return line.partition(":")[2].strip()
    return platform.processor() or "unknown"


def power_source() -> str:
    """A laptop on battery is slower, so its numbers are other numbers."""
    if platform.system() != "Windows":
        return "unknown"
    import ctypes

    status = (ctypes.c_ubyte * 12)()
    if not ctypes.windll.kernel32.GetSystemPowerStatus(status):
        return "unknown"
    return {0: "battery", 1: "mains"}.get(status[0], "unknown")


def output_of(*command: str, cwd: Path = REPO) -> str:
    done = subprocess.run(command, cwd=cwd, capture_output=True, text=True, check=True)
    return done.stdout.strip()


def this_runner() -> dict:
    machine = platform.machine().lower()
    return {
        "os": platform.system().lower(),
        "osVersion": platform.version(),
        "arch": {"amd64": "x86_64", "aarch64": "arm64"}.get(machine, machine),
        "cpu": cpu_name(),
        "logicalCpus": os.cpu_count(),
        "power": power_source(),
        "toolchain": output_of("rustc", "--version"),
    }


def this_revision(repo: Path) -> dict:
    measured = ("crates", "fixtures/datasets", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml")
    changes = output_of("git", "status", "--porcelain", "--", *measured, cwd=repo)
    return {
        "revision": output_of("git", "rev-parse", "HEAD", cwd=repo),
        "uncommittedCode": bool(changes),
    }


# ------------------------------------------------------------------ measurements


def percentiles(times: list[float]) -> dict:
    """Nearest-rank percentiles: each is the time of one real operation."""
    ordered = sorted(times)
    return {
        name: ordered[math.ceil(share * len(ordered) / 100) - 1] for name, share in SHARES.items()
    }


def is_time(value: object) -> bool:
    return type(value) in (int, float) and math.isfinite(value) and value > 0


def read_json(path: Path, name: str) -> object:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise Incomparable(f"{name}: {path} is missing") from None
    except (OSError, ValueError) as error:
        raise Incomparable(f"{name}: {path} cannot be read: {error}") from None


def newest_code(repo: Path) -> tuple[float, Path]:
    """The last change of anything the benchmarks are made of."""
    files = [repo / name for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml")]
    for folder in ("crates", "fixtures/datasets"):
        files.extend(path for path in (repo / folder).rglob("*") if path.is_file())
    return max((path.stat().st_mtime, path) for path in files if path.is_file())


def read_run(folder: Path, name: str, bench: Bench, code: tuple[float, Path]) -> dict:
    """One benchmark of one run, checked and reduced to its percentiles."""
    path = folder / "sample.json"
    sample = read_json(path, name)
    description = read_json(folder / "benchmark.json", name)
    try:
        times, counts = sample["times"], sample["iters"]
        elements = (description["throughput"] or {}).get("Elements")
    except (AttributeError, KeyError, TypeError):
        raise Incomparable(f"{name}: {path} is not a Criterion sample") from None
    if path.stat().st_mtime < code[0]:
        raise Incomparable(
            f"{name}: {path} is older than {code[1]}; measure again after a change of the code"
        )
    if len(times) != bench.samples or len(counts) != len(times):
        raise Incomparable(f"{name}: {len(times)} samples instead of {bench.samples}")
    if any(count != 1 for count in counts):
        raise Incomparable(
            f"{name}: a sample is the average of up to {max(counts):,.0f} operations; "
            "the p95 of averages hides the slow ones"
        )
    if not all(is_time(time) for time in times):
        raise Incomparable(f"{name}: a sample is zero, negative or not a number")
    if elements != bench.elements:
        raise Incomparable(f"{name}: measured a size of {elements}, expected {bench.elements}")
    return percentiles(times)


def collect(criterion: Path, runs: list[str], benches: dict, repo: Path) -> list[dict]:
    """Every expected benchmark of every run. One that is missing is an error."""
    code = newest_code(repo)
    for run in runs:
        if runs.count(run) > 1:
            raise Incomparable(f"{run} is named twice")
        for path in sorted(criterion.glob(f"**/{run}/benchmark.json")):
            found = path.parent.parent.relative_to(criterion).as_posix()
            if found not in benches and path.stat().st_mtime >= code[0]:
                raise Incomparable(f"{found}: a new benchmark; add it to BENCHES in this script")
    measured = []
    for name, bench in benches.items():
        digest = None
        if bench.fixture:
            path = repo / bench.fixture
            if not path.is_file():
                raise Incomparable(f"{name}: its data {path} is missing")
            # Git may change line ends on checkout; the data is the same.
            digest = hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n")).hexdigest()
        measured.append(
            {
                "id": name,
                "unit": "ns",
                "elements": bench.elements,
                "samples": bench.samples,
                "warmUpSeconds": WARM_UP_SECONDS,
                "fixture": bench.fixture,
                "fixtureSha256": digest,
                "runs": [
                    read_run(criterion / name / run, f"{name}, {run}", bench, code) for run in runs
                ],
            }
        )
    return measured


# ----------------------------------------------------------------------- records


def measured_at(record: dict) -> datetime | None:
    try:
        moment = datetime.fromisoformat(record.get("measuredAt"))
    except (TypeError, ValueError):
        return None
    return moment if moment.tzinfo else None


def validate(record: object, name: str, benches: dict) -> dict:
    """The benchmarks of a record by name, or why it is not a usable record."""

    def need(condition: bool, problem: str) -> None:
        if not condition:
            raise Incomparable(f"{name}: {problem}")

    need(isinstance(record, dict), "not a record")
    need(record.get("schema") == SCHEMA, f"schema {record.get('schema')!r}, expected {SCHEMA!r}")
    need(isinstance(record.get("runner"), dict), "does not say which computer measured it")
    need(bool(record.get("revision")), "does not say which revision was measured")
    need(measured_at(record) is not None, "does not say when it was measured")
    listed = record.get("benchmarks")
    need(isinstance(listed, list), "has no benchmarks")
    found: dict = {}
    for item in listed:
        need(isinstance(item, dict) and isinstance(item.get("id"), str), "a benchmark has no name")
        label = item["id"]
        need(label not in found, f"{label} is there twice")
        need(item.get("unit") == "ns", f"{label}: unit {item.get('unit')!r}, expected 'ns'")
        need(is_time(item.get("samples")), f"{label}: no samples")
        runs = item.get("runs")
        need(isinstance(runs, list) and bool(runs), f"{label}: no runs")
        for run in runs:
            values = [run.get(share) for share in SHARES] if isinstance(run, dict) else [None]
            need(all(map(is_time, values)), f"{label}: a time is zero, negative or not a number")
            need(values == sorted(values), f"{label}: p50, p95 and p99 are out of order")
        found[label] = item
    for label in benches:
        need(label in found, f"{label} is missing")
    return found


def same_conditions(baseline: dict, candidate: dict, benches: dict) -> list[str]:
    """Refuses what cannot be compared. Returns what is only worth a note."""
    old, new = baseline["runner"], candidate["runner"]
    for key in ("os", "arch", "cpu", "logicalCpus", "power"):
        values = old.get(key), new.get(key)
        if values[0] != values[1] and not (key == "power" and "unknown" in values):
            raise Incomparable(
                f"another computer or condition: {key} was {values[0]!r} and is {values[1]!r}"
            )
    for label in benches:
        before, after = (
            next(item for item in record["benchmarks"] if item["id"] == label)
            for record in (baseline, candidate)
        )
        for key in ("elements", "samples", "warmUpSeconds", "fixtureSha256"):
            if before.get(key) != after.get(key):
                raise Incomparable(
                    f"{label}: another workload, {key} was {before.get(key)} and is "
                    f"{after.get(key)}; it needs a new baseline"
                )
        # The quietest of five runs is lower than the quietest of one.
        counts = len(before["runs"]), len(after["runs"])
        if counts[0] != counts[1]:
            raise Incomparable(
                f"{label}: the baseline has {counts[0]} runs and this measurement {counts[1]}; "
                "measure as many"
            )
    notes = [
        f"note: {key} was {old.get(key)} and is {new.get(key)}"
        for key in ("toolchain", "osVersion")
        if old.get(key) != new.get(key)
    ]
    hours = abs((measured_at(candidate) - measured_at(baseline)).total_seconds()) / 3600
    if hours > 1:
        notes.append(
            f"note: measured {hours:.1f} hours apart. The same code can differ by more than 10%"
            " between two hours (D-192); scripts/dev/bench-turns.sh measures both now"
        )
    return notes


# ----------------------------------------------------------------------- verdict


def milliseconds(nanoseconds: float) -> str:
    return f"{nanoseconds / 1e6:.4f}"


def p95s(item: dict) -> list[float]:
    return [run["p95"] for run in item["runs"]]


def slower(before: dict, after: dict, max_pct: Fraction) -> tuple[list[str], list[str]]:
    """What got slower in the quietest run and in the middle run.

    Slower code is slower in both. A busy computer moves the middle run, and one
    lucky run moves the quietest, but rarely both. On equal code, each of the two
    alone raised an alarm in about every third check (D-190).
    """
    lines = [
        f"{'p95 in ms':<28}{'quietest run':>20}{'':>10}{'middle run':>20}",
        f"{'':<28}{'before':>10}{'now':>10}{'change':>10}{'before':>10}{'now':>10}{'change':>10}",
    ]
    findings = []
    for label in before:
        line, changes = f"{label:<28}", []
        for pick in (min, statistics.median):
            old, new = pick(p95s(before[label])), pick(p95s(after[label]))
            change = Fraction(new) / Fraction(old) * 100 - 100  # exact, so 10% is 10%
            changes.append(change)
            line += f"{milliseconds(old):>10}{milliseconds(new):>10}{float(change):>+9.1f}%"
        if min(changes) > max_pct:
            line += "  SLOWER"
            findings.append(
                f"{label} is {float(min(changes)):.1f}% slower, allowed {float(max_pct):g}%"
            )
        lines.append(line)
    return lines, findings


def over_budget(measured: dict, benches: dict) -> tuple[list[str], list[str]]:
    lines = [f"{'p95 in ms':<28}{'middle run':>12}{'worst run':>12}{'budget':>12}"]
    findings = []
    for label, bench in benches.items():
        if bench.budget_ms is None:
            continue
        middle, worst = statistics.median(p95s(measured[label])), max(p95s(measured[label]))
        mark = ""
        if middle > bench.budget_ms * 1e6:
            mark = "  OVER BUDGET"
            findings.append(f"{label} needs {milliseconds(middle)} ms, allowed {bench.budget_ms:g}")
        lines.append(
            f"{label:<28}{milliseconds(middle):>12}{milliseconds(worst):>12}"
            f"{bench.budget_ms:>12g}{mark}"
        )
    return lines, findings


def described(record: dict) -> str:
    runner, state = record["runner"], " with uncommitted code" * bool(record.get("uncommittedCode"))
    return (
        f"{str(record['revision'])[:12]}{state}, measured {record.get('measuredAt')} on "
        f"{runner.get('cpu')}, {runner.get('os')}, power: {runner.get('power')}"
    )


# -------------------------------------------------------------------------- main


def default_criterion(repo: Path, environ) -> Path:
    if environ.get("CRITERION_HOME"):
        return Path(environ["CRITERION_HOME"])
    return Path(environ.get("CARGO_TARGET_DIR") or repo / "target") / "criterion"


def candidate_record(options, benches, repo, runner, revision, environ) -> dict:
    if options.candidate:
        return read_json(options.candidate, str(options.candidate))
    criterion = options.criterion or default_criterion(repo, environ)
    measured = collect(criterion, options.runs.split(","), benches, repo)
    return {
        "schema": SCHEMA,
        "measuredAt": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        **(revision or this_revision(repo)),
        "runner": runner or this_runner(),
        "benchmarks": measured,
    }


def check(options, benches, repo, runner, revision, environ) -> int:
    if options.write and options.write.exists():
        raise Incomparable(f"{options.write} already exists; a record never replaces a file")
    candidate = candidate_record(options, benches, repo, runner, revision, environ)
    after = validate(candidate, str(options.candidate or "this measurement"), benches)
    if options.write:
        text = json.dumps(candidate, indent=2, allow_nan=False) + "\n"
        options.write.write_text(text, encoding="utf-8", newline="\n")
        print(f"record written to {options.write}")
    print(f"now:      {described(candidate)}")

    findings: list[str] = []
    if not options.collect:
        path = options.baseline or repo / BASELINE
        baseline = read_json(path, "the baseline")
        before = validate(baseline, str(path), benches)
        if baseline.get("uncommittedCode"):
            raise Incomparable(f"{path}: measured code that was not committed")
        print(f"baseline: {described(baseline)}")
        for note in same_conditions(baseline, candidate, benches):
            print(note)
        lines, findings = slower(
            {label: before[label] for label in benches}, after, options.max_pct
        )
        print("\n" + "\n".join(lines))
    lines, too_slow = over_budget(after, benches)
    findings += too_slow
    print("\n" + "\n".join(lines) + "\n" + NOT_MEASURED + "\n")

    if not findings:
        print("COLLECTED" if options.collect else "PASS")
        return 0
    noisy = environ.get("BENCH_NOISY_RUNNER", "").strip()
    print("\n".join(("WARNING: " if noisy else "FAIL: ") + finding for finding in findings))
    if noisy:
        print(f"Not a pass and not a failure: declared a noisy runner ({noisy}).")
    return 0 if noisy else 1


def main(argv=None, benches=None, repo=REPO, runner=None, revision=None, environ=None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument(
        "--max-pct", type=Fraction, default=Fraction(10), help="allowed rise of p95, in percent"
    )
    parser.add_argument("--runs", default="pr", help="names given to --save-baseline, with commas")
    parser.add_argument("--criterion", type=Path, help="folder with the results of Criterion")
    parser.add_argument("--baseline", type=Path, help=f"another record than {BASELINE}")
    parser.add_argument("--candidate", type=Path, help="a record to check instead of a measurement")
    parser.add_argument("--write", type=Path, help="also save the measurement as a new record")
    parser.add_argument("--collect", action="store_true", help="check only the budgets")
    options = parser.parse_args(argv)
    try:
        return check(
            options,
            BENCHES if benches is None else benches,
            repo,
            runner,
            revision,
            os.environ if environ is None else environ,
        )
    except (Incomparable, OSError, subprocess.CalledProcessError) as problem:
        print(f"CANNOT COMPARE: {problem}")
        return 2


if __name__ == "__main__":
    sys.exit(main())
