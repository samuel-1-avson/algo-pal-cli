#!/usr/bin/env bash
# Hash-stamped green gate for Algo Pal (V-01).
#
# POSIX twin of scripts/dev/preflight.ps1: format check, clippy with warnings
# denied, the workspace test suite, parity, doctests, cargo deny and cargo
# audit. With --stamp it also writes target/preflight-stamp.json describing
# the commit SHA, the system and its tools, every gate's state/duration and the
# test counts.
#
# Usage:
#   bash scripts/dev/preflight.sh [--quick] [--stamp] [--no-coverage]
#                                  [--stamp-path <file>]
#
#   --quick        fmt + clippy + secret scan only (skips tests/deny/audit)
#   --stamp        write target/preflight-stamp.json (JSON, UTF-8)
#   --no-coverage  skip `cargo llvm-cov --workspace --summary-only --json`
#                  (needs cargo-llvm-cov + llvm-tools-preview); full runs
#                  include coverage by default, --quick skips it
#   --stamp-path   override the stamp location (default target/preflight-stamp.json)
#
# Sandbox: all ALGOPAL_* dirs point at an isolated preflight directory, never
# at Run 4 (~/.algopal/soak-e07c). Override with ALGOPAL_PREFLIGHT_SANDBOX.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO_ROOT"

QUICK=0
STAMP=0
COVERAGE=1
STAMP_PATH="target/preflight-stamp.json"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --quick) QUICK=1 ;;
        --stamp) STAMP=1 ;;
        --coverage) COVERAGE=1 ;;
        --no-coverage) COVERAGE=0 ;;
        --stamp-path)
            if [[ $# -lt 2 ]]; then echo "preflight: --stamp-path needs a value" >&2; exit 2; fi
            STAMP_PATH="$2"
            shift
            ;;
        -h|--help)
            sed -n '2,22p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) echo "preflight: unknown argument: $1" >&2; exit 2 ;;
    esac
    shift
done
if [[ "$QUICK" -eq 1 ]]; then COVERAGE=0; fi

# Pick the target dir before sourcing cargo-env.sh (which fills an unset one).
if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
    if [[ -d "C:/Users/samue/.algopal-audit-20261213/target" ]]; then
        export CARGO_TARGET_DIR="C:/Users/samue/.algopal-audit-20261213/target"
    else
        export CARGO_TARGET_DIR="$REPO_ROOT/target"
    fi
fi

SANDBOX_ROOT="${ALGOPAL_PREFLIGHT_SANDBOX:-${TMPDIR:-/tmp}/algopal-preflight}"
case "$SANDBOX_ROOT" in
    *soak-e07c*)
        echo "preflight: refusing sandbox '$SANDBOX_ROOT' (Run 4 path)" >&2
        exit 2
        ;;
esac
mkdir -p "$SANDBOX_ROOT"/{config,data,cache,logs,history}

# The program takes every ALGOPAL_* variable for a setting. The name above is not
# one, and a setting of this account must not change what is tested.
for name in $(compgen -v ALGOPAL_ || true); do unset "$name"; done

export PATH="$HOME/.cargo/bin:/c/Users/samue/.cargo/bin:/c/Program Files/Git/cmd:$PATH"
export ALGOPAL_ALERTS__DESKTOP=false
export ALGOPAL_CONFIG_DIR="$SANDBOX_ROOT/config"
export ALGOPAL_DATA_DIR="$SANDBOX_ROOT/data"
export ALGOPAL_CACHE_DIR="$SANDBOX_ROOT/cache"
export ALGOPAL_LOG_DIR="$SANDBOX_ROOT/logs"
export ALGOPAL_HISTORY_DIR="$SANDBOX_ROOT/history"
export CARGO_TERM_COLOR=never
if [[ -z "${CARGO_BUILD_JOBS:-}" ]]; then export CARGO_BUILD_JOBS=4; fi
if [[ -z "${INSTA_UPDATE:-}" ]]; then export INSTA_UPDATE=no; fi

case "$(uname -s 2>/dev/null || echo unknown)" in
    MINGW*|MSYS*|CYGWIN*)
        if [[ -f scripts/dev/cargo-env.sh ]]; then
            # shellcheck source=/dev/null
            . scripts/dev/cargo-env.sh
        fi
        ;;
esac

LOG_DIR="$SANDBOX_ROOT/logs"
FAILED=0
declare -a GATE_NAMES=()
declare -a GATE_STATES=()
declare -a GATE_CODES=()
declare -a GATE_SECS=()
declare -a GATE_LOGS=()

TEST_PASSED=""
TEST_FAILED=""
TEST_SKIPPED=""
PARITY_PASSED=""
PARITY_FAILED=""
PARITY_SKIPPED=""
COVERAGE_STATE="SKIPPED"
COVERAGE_PERCENT="null"
COVERAGE_REASON="skipped (--quick/--no-coverage)"

json_escape() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    printf '%s' "$s"
}

# The first line that a command prints, as JSON text. Empty if it cannot run.
first_line() {
    json_escape "$({ "$@" 2>/dev/null || true; } | sed -n 1p)"
}

# Stage guard: never let a .env file reach a commit.
STAGED_BAD="$(git -c core.quotepath=false diff --cached --name-only 2>/dev/null \
    | grep -E '(^|/)\.env(\.|$)' | grep -vE '\.env\.example$' || true)"
if [[ -n "$STAGED_BAD" ]]; then
    SCAN_STATE="FAIL"
    SCAN_DETAIL="staged credential-like file(s): $(printf '%s' "$STAGED_BAD" | tr '\n' ' ')"
    FAILED=1
    echo "preflight: FAIL staged credential-like file(s): $SCAN_DETAIL" >&2
else
    SCAN_STATE="PASS"
    SCAN_DETAIL="no .env* file staged"
fi

run_gate() {
    local name="$1"; shift
    local log="$LOG_DIR/preflight-$name.log"
    local t0=$SECONDS
    set +e
    cargo "$@" > "$log" 2>&1
    local code=$?
    set -e
    local secs=$((SECONDS - t0))
    local state="PASS"
    if [[ "$code" -ne 0 ]]; then
        state="FAIL"
        FAILED=1
    fi
    GATE_NAMES+=("$name"); GATE_STATES+=("$state"); GATE_CODES+=("$code")
    GATE_SECS+=("$secs"); GATE_LOGS+=("$log")
    printf '  %-28s %-4s %6ss  (exit %s, log %s)\n' "$name" "$state" "$secs" "$code" "$log"
    if [[ "$code" -ne 0 ]]; then
        grep -E '^error(\[|:)|^warning: unused|^[[:space:]]+(FAIL|TIMEOUT) ' "$log" | head -15 || true
    fi
    return 0
}

parse_nextest_counts() {
    local log="$1"
    local line
    line="$(grep -E '^[[:space:]]*Summary \[' "$log" | tail -n 1 || true)"
    local p="" f="" s=""
    if [[ "$line" =~ ([0-9]+)[[:space:]]+passed ]]; then p="${BASH_REMATCH[1]}"; fi
    if [[ "$line" =~ ([0-9]+)[[:space:]]+failed ]]; then f="${BASH_REMATCH[1]}"; fi
    if [[ "$line" =~ ([0-9]+)[[:space:]]+skipped ]]; then s="${BASH_REMATCH[1]}"; fi
    if [[ -z "$p" && -z "$f" ]]; then
        echo "preflight: warning: no nextest Summary line in $log" >&2
    fi
    printf '%s %s %s' "${p:-0}" "${f:-0}" "${s:-0}"
}

echo "preflight: commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown) on $(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
echo "preflight: CARGO_TARGET_DIR=$CARGO_TARGET_DIR sandbox=$SANDBOX_ROOT"

run_gate fmt fmt --all --check
run_gate clippy clippy --workspace --all-targets -- -D warnings

if [[ "$QUICK" -eq 0 ]]; then
    run_gate nextest nextest run --workspace --no-fail-fast --failure-output immediate
    read -r TEST_PASSED TEST_FAILED TEST_SKIPPED <<<"$(parse_nextest_counts "$LOG_DIR/preflight-nextest.log")"
    run_gate parity nextest run -p ap-testkit --features parity --no-fail-fast
    read -r PARITY_PASSED PARITY_FAILED PARITY_SKIPPED <<<"$(parse_nextest_counts "$LOG_DIR/preflight-parity.log")"
    run_gate doctests test --workspace --doc
    run_gate deny deny check
    run_gate audit audit
fi

if [[ "$COVERAGE" -eq 1 ]]; then
    if cargo llvm-cov --version >/dev/null 2>&1; then
        COVERAGE_REASON="cargo llvm-cov"
        run_gate coverage llvm-cov --workspace --summary-only --json
        if [[ "${GATE_STATES[${#GATE_STATES[@]}-1]}" == "PASS" ]]; then
            COVERAGE_STATE="PASS"
            COVERAGE_PERCENT="$(python3 - "$LOG_DIR/preflight-coverage.log" <<'PY' 2>/dev/null || true
import json, sys
raw = open(sys.argv[1], encoding="utf-8", errors="replace").read()
start = raw.find('{"data"')
if start == -1: start = raw.find('{"type"')
if start == -1: print("null"); raise SystemExit
try:
    doc = json.loads(raw[start:])
    data = doc["data"]
    totals = data[0]["totals"] if isinstance(data, list) else data["totals"]
    print(totals["lines"]["percent"])
except Exception:
    print("null")
PY
)"
            if [[ -z "$COVERAGE_PERCENT" ]]; then COVERAGE_PERCENT="null"; fi
        else
            COVERAGE_STATE="FAIL"
            COVERAGE_PERCENT="null"
        fi
    else
        COVERAGE_STATE="FAIL"
        COVERAGE_REASON="cargo-llvm-cov is not installed"
        FAILED=1
        echo "preflight: FAIL coverage requested but cargo-llvm-cov is not installed" >&2
    fi
fi

COVERAGE_ENABLED=$([[ "$COVERAGE" -eq 1 ]] && echo true || echo false)
OVERALL=$([[ "$FAILED" -eq 0 ]] && echo PASS || echo FAIL)

if [[ "$STAMP" -eq 1 ]]; then
    case "$STAMP_PATH" in
        /*|[A-Za-z]:*) STAMP_ABS="$STAMP_PATH" ;;
        *) STAMP_ABS="$REPO_ROOT/$STAMP_PATH" ;;
    esac
    mkdir -p "$(dirname "$STAMP_ABS")"
    DIRTY_COUNT="$(git status --porcelain 2>/dev/null | wc -l | tr -d ' ')"
    COMMIT_SHA="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
    BRANCH="$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
    NOW_UTC="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    {
        printf '{\n'
        printf '  "schema_version": "1.1",\n'
        printf '  "generated_at": "%s",\n' "$NOW_UTC"
        # The image is the one of a hosted runner; empty on a computer of ours.
        printf '  "platform": { "system": "%s", "image": "%s" },\n' \
            "$(first_line uname -srm)" "$(first_line echo "${ImageOS:-}${ImageVersion:+ $ImageVersion}")"
        printf '  "tools": { "rustc": "%s", "cargo": "%s", "nextest": "%s" },\n' \
            "$(first_line rustc --version)" "$(first_line cargo --version)" \
            "$(first_line cargo nextest --version)"
        printf '  "commit_sha": "%s",\n' "$(json_escape "$COMMIT_SHA")"
        printf '  "branch": "%s",\n' "$(json_escape "$BRANCH")"
        printf '  "working_tree_dirty": %s,\n' "$([[ "$DIRTY_COUNT" -gt 0 ]] && echo true || echo false)"
        printf '  "dirty_file_count": %s,\n' "$DIRTY_COUNT"
        printf '  "quick": %s,\n' "$([[ "$QUICK" -eq 1 ]] && echo true || echo false)"
        printf '  "counts": {\n'
        if [[ -n "$TEST_PASSED" ]]; then
            printf '    "tests": { "passed": %s, "failed": %s, "skipped": %s },\n' "$TEST_PASSED" "$TEST_FAILED" "$TEST_SKIPPED"
        else
            printf '    "tests": null,\n'
        fi
        if [[ -n "$PARITY_PASSED" ]]; then
            printf '    "parity": { "passed": %s, "failed": %s, "skipped": %s }\n' "$PARITY_PASSED" "$PARITY_FAILED" "$PARITY_SKIPPED"
        else
            printf '    "parity": null\n'
        fi
        printf '  },\n'
        printf '  "coverage": { "enabled": %s, "state": "%s", "line_percent": %s, "note": "%s" },\n' \
            "$COVERAGE_ENABLED" "$COVERAGE_STATE" "$COVERAGE_PERCENT" "$(json_escape "$COVERAGE_REASON")"
        printf '  "secret_scan": { "state": "%s", "detail": "%s" },\n' "$SCAN_STATE" "$(json_escape "$SCAN_DETAIL")"
        printf '  "gates": {\n'
        local_i=0
        total_gates=${#GATE_NAMES[@]}
        while [[ "$local_i" -lt "$total_gates" ]]; do
            comma=","; [[ "$local_i" -eq $((total_gates - 1)) ]] && comma=""
            printf '    "%s": { "state": "%s", "exit_code": %s, "duration_seconds": %s }%s\n' \
                "${GATE_NAMES[$local_i]}" "${GATE_STATES[$local_i]}" "${GATE_CODES[$local_i]}" "${GATE_SECS[$local_i]}" "$comma"
            local_i=$((local_i + 1))
        done
        printf '  },\n'
        printf '  "overall": "%s"\n' "$OVERALL"
        printf '}\n'
    } > "$STAMP_ABS"
    echo "preflight: stamp written to $STAMP_ABS (overall $OVERALL)"
fi

if [[ "$FAILED" -ne 0 ]]; then
    echo "preflight: FAILED" >&2
    exit 1
fi
echo "preflight: all gates passed"
