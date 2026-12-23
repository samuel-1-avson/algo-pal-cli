#!/usr/bin/env bash
# Unified Path-to-9 v2 build/test/gate/cleanup runner for Algo Pal.
# Isolates ALGOPAL_* directories so active Run 4 (~/.algopal/soak-e07c) is never touched.
#
# Usage:
#   bash scripts/dev/plan-gate.sh status
#   bash scripts/dev/plan-gate.sh test <crate> [nextest-args...]
#   bash scripts/dev/plan-gate.sh full [--no-cleanup]
#   bash scripts/dev/plan-gate.sh bench [runs] [check_bench_regression.py args...]
#   bash scripts/dev/plan-gate.sh cross   (does it compile for Linux and macOS?)
#   bash scripts/dev/plan-gate.sh cleanup [--dry-run|--auto|--apply|--prune-pdbs]
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO_ROOT"

# Prefer an existing target dir; fall back to the warm audit cache so libduckdb-sys stays hot.
if [[ -z "${CARGO_TARGET_DIR:-}" ]] || { [[ ! -d "${CARGO_TARGET_DIR}" ]] && [[ -d "C:/Users/samue/.algopal-audit-20261213/target" ]]; }; then
    if [[ -d "C:/Users/samue/.algopal-audit-20261213/target" ]]; then
        export CARGO_TARGET_DIR="C:/Users/samue/.algopal-audit-20261213/target"
    else
        export CARGO_TARGET_DIR="C:/Users/samue/.cargo-target/algopal"
    fi
fi

# Isolated sandbox dirs — never point at ~/.algopal/soak-e07c.
# NOTE: ALGOPAL_GATE_SANDBOX is only an *input* to this script. It must never
# reach child processes: ap-config reads every ALGOPAL_* env var as a config
# override, so an inherited ALGOPAL_GATE_SANDBOX becomes the unknown setting
# `gate_sandbox` and breaks any test that spawns the real `algopal` binary
# (e.g. daemon_logging_e2e). Keep the input name for compatibility but unset it
# before anything runs.
SANDBOX_ROOT="${ALGOPAL_GATE_SANDBOX:-${GATE_SANDBOX:-C:/Users/samue/.algopal-audit-20261213}}"
unset ALGOPAL_GATE_SANDBOX GATE_SANDBOX
mkdir -p "$SANDBOX_ROOT/tmp" "$SANDBOX_ROOT/logs" "$SANDBOX_ROOT/iso"/{config,data,cache,logs,history}

export PATH="/c/Users/samue/.cargo/bin:/c/Program Files/Git/cmd:$PATH"
export ALGOPAL_ALERTS__DESKTOP=false
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
export CARGO_INCREMENTAL=0
export CARGO_TERM_COLOR=never
export INSTA_UPDATE="${INSTA_UPDATE:-no}"
export ALGOPAL_CONFIG_DIR="$SANDBOX_ROOT/iso/config"
export ALGOPAL_DATA_DIR="$SANDBOX_ROOT/iso/data"
export ALGOPAL_CACHE_DIR="$SANDBOX_ROOT/iso/cache"
export ALGOPAL_LOG_DIR="$SANDBOX_ROOT/iso/logs"
export ALGOPAL_HISTORY_DIR="$SANDBOX_ROOT/iso/history"

# Load MSVC directly (never vcvars64.bat).
if [[ -f "scripts/dev/cargo-env.sh" ]]; then
    # shellcheck source=/dev/null
    . scripts/dev/cargo-env.sh
fi

check_free_disk() {
    local free_gb
    free_gb="$(df -k /c 2>/dev/null | awk 'NR==2{print int($4/1048576)}' || echo 999)"
    if [[ "$free_gb" -lt 10 ]]; then
        echo "[plan-gate] ERROR: only ${free_gb} GB free on C: (< 10 GB). Run cleanup first." >&2
        exit 8
    fi
}

run_step() {
    local name="$1"; shift
    check_free_disk
    local log_file="$SANDBOX_ROOT/logs/gate-${name}.log"
    local t0=$SECONDS
    set +e
    cargo "$@" > "$log_file" 2>&1
    local code=$?
    set -e
    local elapsed=$((SECONDS - t0))
    local free_gb
    free_gb="$(df -k /c 2>/dev/null | awk 'NR==2{print int($4/1048576)}' || echo '?')"
    grep -E '^error(\[|:)|^warning: unused|Summary|^\s+(FAIL|TIMEOUT) ' "$log_file" | sort -u | head -30 || true
    echo "[plan-gate] ${name}: exit=${code} secs=${elapsed} free=${free_gb}G log=${log_file}"
    return "$code"
}

CMD="${1:-status}"
shift || true

case "$CMD" in
    status)
        echo "=== Algo Pal Path-to-9 Builder Status ==="
        git status -sb
        echo "HEAD: $(git log --oneline -n 1)"
        echo "CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
        echo "RUN 4 GUARDRAIL: DO NOT stop/restart/write ~/.algopal/soak-e07c (ends 2026-12-21T03:30Z)"
        bash scripts/dev/cargo-cleanup.sh --target "$CARGO_TARGET_DIR" --dry-run
        ;;

    test)
        if [[ $# -lt 1 ]]; then
            echo "Usage: plan-gate.sh test <crate> [nextest-args...]" >&2
            exit 2
        fi
        CRATE="$1"; shift
        run_step "test-${CRATE}" nextest run -p "$CRATE" --no-fail-fast --failure-output immediate "$@"
        ;;

    full)
        AUTO_CLEAN=1
        if [[ "${1:-}" == "--no-cleanup" ]]; then
            AUTO_CLEAN=0
        fi
        FAIL=0
        run_step "fmt"      fmt --all --check || FAIL=1
        run_step "clippy"   clippy --workspace --all-targets -- -D warnings || FAIL=1
        run_step "tests"    nextest run --workspace --no-fail-fast --failure-output immediate || FAIL=1
        run_step "parity"   nextest run -p ap-testkit --features parity --no-fail-fast || FAIL=1
        run_step "doctests" test --workspace --doc || FAIL=1
        run_step "deny"     deny check || FAIL=1
        run_step "audit"    audit || FAIL=1
        if [[ "$AUTO_CLEAN" -eq 1 ]]; then
            bash scripts/dev/cargo-cleanup.sh --target "$CARGO_TARGET_DIR" --auto || true
        fi
        if [[ "$FAIL" -ne 0 ]]; then
            echo "[plan-gate] FULL GATE FAILED — see logs above." >&2
            exit 1
        fi
        echo "[plan-gate] FULL GATE PASSED."
        ;;

    bench)
        # V-06, see docs/rust-tui/benchmarks/README.md.
        RUNS="${1:-5}"
        shift || true
        if [[ ! "$RUNS" =~ ^[1-9][0-9]*$ ]]; then
            echo "Usage: plan-gate.sh bench [runs] [check_bench_regression.py args...]" >&2
            exit 2
        fi
        OUT="$SANDBOX_ROOT/bench/$(date -u +%Y%m%dT%H%M%SZ)"
        check_free_disk
        if [[ " $* " != *" --collect "* ]]; then
            exec bash scripts/dev/bench-turns.sh "$RUNS" "$OUT" "$@"
        fi
        # Only the numbers of this code, for a new baseline.
        mkdir -p "$OUT"
        export CRITERION_HOME="$OUT/criterion"
        NAMES=""
        for RUN in $(seq 1 "$RUNS"); do
            check_free_disk
            if ! bash scripts/dev/bench.sh "run$RUN" > "$OUT/run$RUN.log" 2>&1; then
                echo "[plan-gate] bench: run $RUN failed, see $OUT/run$RUN.log" >&2
                exit 2
            fi
            echo "[plan-gate] bench: run $RUN of $RUNS done"
            NAMES="${NAMES:+$NAMES,}run$RUN"
        done
        # pipefail keeps the exit code of the check.
        py -3 -B scripts/dev/check_bench_regression.py --runs "$NAMES" \
            --write "$OUT/record.json" "$@" 2>&1 | tee "$OUT/check.log"
        ;;

    cross)
        check_free_disk
        exec bash scripts/dev/cross-check.sh "$SANDBOX_ROOT/logs"
        ;;

    cleanup)
        bash scripts/dev/cargo-cleanup.sh --target "$CARGO_TARGET_DIR" "$@"
        ;;

    *)
        echo "Unknown command: $CMD (expected: status | test | full | bench | cross | cleanup)" >&2
        exit 2
        ;;
esac
