#!/usr/bin/env python3
"""Safe, DuckDB-preserving Rust build artifact auto-cleanup for Algo Pal.

Safety invariants (cannot be bypassed by accident):
1. Never touches Run 4 paths (`soak-e07c`, `algopal-20261214.exe`, `.algopal/bin`, `.git`, `fixtures`).
2. Refuses to delete anything if `cargo`, `rustc`, or an `algopal` binary is running from the target dir.
3. Preserves `libduckdb-sys` / `duckdb` compiled C++ artifacts by default (avoids 15-30 min cold rebuilds).
4. Defaults to `--dry-run` unless `--apply` or `--auto` is explicitly passed.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path
from typing import Iterable

HASH_RE = re.compile(r"^(.+)-([0-9a-f]{16})$")
PROTECTED_SUBSTRINGS = (
    "soak-e07c",
    "algopal-20261214",
    ".algopal/bin",
    ".algopal\\bin",
    "fixtures/datasets",
    "fixtures/golden",
    ".git",
)
DUCKDB_TOKENS = ("duckdb", "libduckdb")


def fmt_bytes(n: int) -> str:
    if n >= 1024**3:
        return f"{n / (1024**3):.2f} GB"
    if n >= 1024**2:
        return f"{n / (1024**2):.1f} MB"
    if n >= 1024:
        return f"{n / 1024:.1f} KB"
    return f"{n} B"


def is_protected_path(path: Path) -> bool:
    norm = str(path).replace("\\", "/").lower()
    return any(tok.replace("\\", "/") in norm for tok in PROTECTED_SUBSTRINGS)


def is_duckdb_artifact(path: Path) -> bool:
    norm = str(path).replace("\\", "/").lower()
    return any(tok in norm for tok in DUCKDB_TOKENS)


def dir_size_bytes(root: Path) -> int:
    total = 0
    if not root.exists():
        return 0
    for p in root.rglob("*"):
        if p.is_file():
            try:
                total += p.stat().st_size
            except OSError:
                pass
    return total


def disk_free_bytes(path: Path) -> int:
    probe = path if path.exists() else path.parent
    while not probe.exists() and probe.parent != probe:
        probe = probe.parent
    return shutil.disk_usage(probe).free


def detect_active_processes(target_dir: Path) -> list[str]:
    """Return active cargo/rustc/algopal processes that would conflict with cleaning target_dir."""
    hits: list[str] = []
    target_norm = str(target_dir.resolve()).replace("\\", "/").lower()

    if os.name == "nt":
        ps_cmd = (
            "Get-CimInstance Win32_Process | "
            "Where-Object { $_.Name -match '^(cargo|rustc|rustdoc|algopal).*\\.exe$' } | "
            "ForEach-Object { \"$($_.ProcessId)|$($_.Name)|$($_.ExecutablePath)\" }"
        )
        try:
            res = subprocess.run(
                ["powershell", "-NoProfile", "-Command", ps_cmd],
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
            for line in res.stdout.splitlines():
                line = line.strip()
                if not line or "|" not in line:
                    continue
                pid, name, exe = (line.split("|", 2) + ["", ""])[:3]
                exe_norm = exe.replace("\\", "/").lower()
                low_name = name.lower()
                if low_name.startswith(("cargo", "rustc", "rustdoc")):
                    hits.append(f"{name} (pid {pid})")
                elif low_name.startswith("algopal") and target_norm in exe_norm:
                    hits.append(f"{name} (pid {pid}) from target dir")
        except Exception as exc:
            hits.append(f"process-check-failed: {exc}")
    else:
        try:
            res = subprocess.run(
                ["ps", "-eo", "pid,comm,args"],
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )
            for line in res.stdout.splitlines()[1:]:
                parts = line.strip().split(None, 2)
                if len(parts) < 2:
                    continue
                pid, comm = parts[0], parts[1].lower()
                args = parts[2].lower() if len(parts) > 2 else ""
                if comm in ("cargo", "rustc", "rustdoc"):
                    hits.append(f"{comm} (pid {pid})")
                elif "algopal" in comm and target_norm in args:
                    hits.append(f"{comm} (pid {pid}) from target dir")
        except Exception as exc:
            hits.append(f"process-check-failed: {exc}")
    return hits


def collect_tier1_candidates(
    target_dir: Path,
    log_dirs: Iterable[Path],
    include_duckdb: bool,
    log_days: int,
    keep_logs: int,
) -> list[tuple[str, Path, int]]:
    """Tier 1: zero-rebuild-cost cleanup (incremental, tmp, old duplicate hashes in deps, old logs)."""
    candidates: list[tuple[str, Path, int]] = []

    for profile in ("debug", "release"):
        pdir = target_dir / profile
        if not pdir.exists():
            continue

        inc = pdir / "incremental"
        if inc.exists() and inc.is_dir():
            sz = dir_size_bytes(inc)
            if sz > 0:
                candidates.append(("incremental", inc, sz))

        deps = pdir / "deps"
        if deps.exists() and deps.is_dir():
            groups: dict[tuple[str, str], list[tuple[float, int, Path]]] = defaultdict(list)
            for item in deps.iterdir():
                if not item.is_file():
                    continue
                if not include_duckdb and is_duckdb_artifact(item):
                    continue
                m = HASH_RE.match(item.stem)
                if not m:
                    continue
                crate_stem = m.group(1)
                suf = item.suffix.lower()
                try:
                    st = item.stat()
                except OSError:
                    continue
                groups[(crate_stem, suf)].append((st.st_mtime, st.st_size, item))

            for (_crate, _suf), entries in groups.items():
                if len(entries) <= 1:
                    continue
                entries.sort(key=lambda x: x[0], reverse=True)
                for _mt, sz, path in entries[1:]:
                    candidates.append(("dup-hash", path, sz))

    for scratch_name in ("tmp", "nextest"):
        sdir = target_dir / scratch_name
        if sdir.exists() and sdir.is_dir():
            for child in sdir.iterdir():
                try:
                    sz = dir_size_bytes(child) if child.is_dir() else child.stat().st_size
                except OSError:
                    sz = 0
                candidates.append(("scratch", child, sz))

    cutoff = time.time() - (log_days * 86400)
    for ldir in log_dirs:
        if not ldir.exists() or not ldir.is_dir():
            continue
        logs: list[tuple[float, int, Path]] = []
        for f in ldir.iterdir():
            if f.is_file() and f.suffix.lower() in (".log", ".txt"):
                try:
                    st = f.stat()
                    logs.append((st.st_mtime, st.st_size, f))
                except OSError:
                    pass
        logs.sort(key=lambda x: x[0], reverse=True)
        for mt, sz, path in logs[keep_logs:]:
            if mt < cutoff:
                candidates.append(("old-log", path, sz))

    return candidates


def collect_tier2_candidates(
    target_dir: Path,
    already_selected: set[Path],
    include_duckdb: bool,
    test_age_hours: float,
) -> list[tuple[str, Path, int]]:
    """Tier 2: prune .pdb debug symbols and stale hashed test binaries in deps/ (keeps .rlib/.rmeta/DuckDB)."""
    candidates: list[tuple[str, Path, int]] = []
    cutoff = time.time() - (test_age_hours * 3600.0)

    for profile in ("debug", "release"):
        deps = target_dir / profile / "deps"
        if not deps.exists() or not deps.is_dir():
            continue
        for item in deps.iterdir():
            if not item.is_file() or item in already_selected:
                continue
            if not include_duckdb and is_duckdb_artifact(item):
                continue
            suf = item.suffix.lower()
            try:
                st = item.stat()
            except OSError:
                continue
            if suf == ".pdb":
                candidates.append(("pdb-symbol", item, st.st_size))
            elif suf == ".exe" and HASH_RE.match(item.stem) and st.st_mtime < cutoff:
                candidates.append(("stale-test-exe", item, st.st_size))

    return candidates


def delete_candidates(candidates: list[tuple[str, Path, int]]) -> tuple[int, int, list[str]]:
    freed = 0
    deleted = 0
    errors: list[str] = []
    for _kind, path, sz in candidates:
        if is_protected_path(path):
            errors.append(f"REFUSED protected path: {path}")
            continue
        try:
            if path.is_dir():
                shutil.rmtree(path)
            elif path.exists():
                path.unlink()
            freed += sz
            deleted += 1
        except OSError as exc:
            errors.append(f"{path}: {exc}")
    return freed, deleted, errors


def default_target_dir() -> Path:
    env_dir = os.environ.get("CARGO_TARGET_DIR")
    warm = Path.home() / ".algopal-audit-20261213" / "target"
    if env_dir and Path(env_dir).exists():
        return Path(env_dir)
    if warm.exists():
        return warm
    if env_dir:
        return Path(env_dir)
    return Path.home() / ".cargo-target" / "algopal"


def main() -> int:
    parser = argparse.ArgumentParser(description="Safe Rust build cache auto-cleanup for Algo Pal.")
    parser.add_argument("--target", type=Path, default=default_target_dir(), help="CARGO_TARGET_DIR to inspect/clean.")
    parser.add_argument("--max-gb", type=float, default=12.0, help="Auto-cleanup target size trigger in GB (default: 12.0).")
    parser.add_argument("--min-free-gb", type=float, default=20.0, help="Auto-cleanup low free disk trigger in GB (default: 20.0).")
    parser.add_argument("--test-age-hours", type=float, default=24.0, help="Age in hours before hashed test .exe binaries count as stale (default: 24).")
    parser.add_argument("--log-days", type=int, default=7, help="Delete build logs older than N days (default: 7).")
    parser.add_argument("--keep-logs", type=int, default=20, help="Always keep the newest N build logs (default: 20).")
    parser.add_argument("--include-duckdb", action="store_true", help="Allow touching DuckDB build artifacts (NOT recommended; causes slow rebuilds).")
    parser.add_argument("--prune-pdbs", action="store_true", help="Include Tier 2 (.pdb symbols & stale test .exe) during --apply or --dry-run.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dry-run", action="store_true", help="Report reclaimable space without deleting anything (default).")
    mode.add_argument("--apply", action="store_true", help="Run safe cleanup now.")
    mode.add_argument("--auto", action="store_true", help="Clean only when target > --max-gb or free disk < --min-free-gb.")
    parser.add_argument("--json", action="store_true", help="Emit JSON summary.")
    args = parser.parse_args()

    target_dir: Path = args.target
    if is_protected_path(target_dir):
        print(f"ERROR: target path is protected and cannot be cleaned: {target_dir}", file=sys.stderr)
        return 2

    if not target_dir.exists():
        summary = {"target": str(target_dir), "exists": False, "action": "noop"}
        print(json.dumps(summary, indent=2) if args.json else f"Target dir does not exist: {target_dir}")
        return 0

    log_dirs = [target_dir.parent / "logs", target_dir / "logs"]
    before_bytes = dir_size_bytes(target_dir)
    free_before = disk_free_bytes(target_dir)
    before_gb = before_bytes / (1024**3)
    free_before_gb = free_before / (1024**3)

    t1 = collect_tier1_candidates(target_dir, log_dirs, args.include_duckdb, args.log_days, args.keep_logs)
    t1_paths = {p for _, p, _ in t1}
    t2 = collect_tier2_candidates(target_dir, t1_paths, args.include_duckdb, args.test_age_hours)

    t1_bytes = sum(sz for _, _, sz in t1)
    t2_bytes = sum(sz for _, _, sz in t2)

    is_dry = args.dry_run or (not args.apply and not args.auto)
    should_run = False
    use_tier2 = args.prune_pdbs

    if args.apply:
        should_run = True
    elif args.auto:
        if before_gb > args.max_gb or free_before_gb < args.min_free_gb:
            should_run = True
            if (before_bytes - t1_bytes) / (1024**3) > args.max_gb or (free_before + t1_bytes) / (1024**3) < args.min_free_gb:
                use_tier2 = True

    active_procs: list[str] = []
    freed_bytes = 0
    deleted_count = 0
    errors: list[str] = []
    action = "dry-run" if is_dry else ("skipped-under-threshold" if not should_run else "cleaned")

    if should_run and not is_dry:
        active_procs = detect_active_processes(target_dir)
        if active_procs:
            action = "blocked-active-processes"
        else:
            selected = list(t1) + (list(t2) if use_tier2 else [])
            freed_bytes, deleted_count, errors = delete_candidates(selected)

    after_bytes = before_bytes if action != "cleaned" else dir_size_bytes(target_dir)
    free_after = free_before if action != "cleaned" else disk_free_bytes(target_dir)

    by_kind: dict[str, int] = defaultdict(int)
    for k, _p, sz in t1 + (t2 if (use_tier2 or is_dry) else []):
        by_kind[k] += sz

    summary = {
        "target": str(target_dir),
        "action": action,
        "duckdb_protected": not args.include_duckdb,
        "before_gb": round(before_gb, 2),
        "after_gb": round(after_bytes / (1024**3), 2),
        "free_before_gb": round(free_before_gb, 2),
        "free_after_gb": round(free_after / (1024**3), 2),
        "reclaimable_tier1_gb": round(t1_bytes / (1024**3), 2),
        "reclaimable_tier2_gb": round(t2_bytes / (1024**3), 2),
        "freed_gb": round(freed_bytes / (1024**3), 2),
        "deleted_items": deleted_count,
        "active_processes": active_procs,
        "breakdown_mb": {k: round(v / (1024**2), 1) for k, v in sorted(by_kind.items())},
        "errors": errors[:10],
    }

    if args.json:
        print(json.dumps(summary, indent=2))
    else:
        print(f"[cargo-cleanup] target={target_dir} action={action} duckdb_protected={not args.include_duckdb}")
        print(
            f"  size: {fmt_bytes(before_bytes)} -> {fmt_bytes(after_bytes)} | "
            f"disk free: {fmt_bytes(free_before)} -> {fmt_bytes(free_after)}"
        )
        print(
            f"  reclaimable: Tier1(incremental/dup-hash/scratch/logs)={fmt_bytes(t1_bytes)} "
            f"| Tier2(pdbs/stale-test-exe)={fmt_bytes(t2_bytes)}"
        )
        if active_procs:
            print(f"  SKIPPED (active processes): {', '.join(active_procs)}")
        elif action == "cleaned":
            print(f"  freed: {fmt_bytes(freed_bytes)} across {deleted_count} item(s)")
        if errors:
            print(f"  warnings/errors ({len(errors)}): {errors[0]}")

    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
