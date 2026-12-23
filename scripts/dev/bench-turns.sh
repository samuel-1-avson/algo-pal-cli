#!/usr/bin/env bash
# Is this code slower than the baseline revision (V-06)? Measures both, in turns:
#
#   bash scripts/dev/bench-turns.sh <runs> <new folder> [check_bench_regression.py args...]
#
# The same code was up to 17% slower three hours later, on the same computer
# (D-192). So only the revision is taken from baseline.json. A copy of it is
# measured again next to this code, and a slow hour slows both.
#
# Exit codes: those of check_bench_regression.py. This repository is only read.
set -euo pipefail

if [[ $# -lt 2 || ! "$1" =~ ^[1-9][0-9]*$ ]]; then
    echo "Usage: bench-turns.sh <runs> <new folder> [check_bench_regression.py args...]" >&2
    exit 2
fi

# Exit code 1 means "slower", so nothing else may end with it.
stop() {
    echo "CANNOT COMPARE: $1" >&2
    exit 2
}

RUNS="$1"
NOW="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
[[ ! -e "$2" ]] || stop "$2 already exists"
mkdir -p "$2" || stop "cannot create $2"
OUT="$(cd "$2" && { pwd -W 2>/dev/null || pwd; })"
shift 2
PYTHON=(python3 -B)
if [[ "${OS:-}" == Windows_NT ]]; then PYTHON=(py -3 -B); fi

REVISION="$("${PYTHON[@]}" -c 'import json, sys; print(json.load(open(sys.argv[1]))["revision"])' \
    "$NOW/docs/rust-tui/benchmarks/baseline.json")" || stop "the baseline cannot be read"
[[ "$REVISION" =~ ^[0-9a-f]{40}$ ]] || stop "the baseline names no revision"
BEFORE="$OUT/code-before"
{ git clone --quiet --shared --no-checkout "$NOW" "$BEFORE" \
    && git -C "$BEFORE" checkout --quiet --detach "$REVISION"; } \
    || stop "revision $REVISION cannot be checked out"

# Two build folders: Cargo takes the program of one copy for that of the other.
TARGET="${CARGO_TARGET_DIR:-$NOW/target}"
measure() { # <before|now> <repository> <build folder> <run>
    local log="$OUT/$1-$4.log"
    if ! CARGO_TARGET_DIR="$3" CRITERION_HOME="$OUT/criterion-$1" \
        bash "$2/scripts/dev/bench.sh" "$4" > "$log" 2>&1; then
        tail -n 30 "$log" >&2
        stop "$4 of the code '$1' failed, see $log"
    fi
    echo "$4 of $RUNS: '$1' measured"
}
NAMES=""
for ((RUN = 1; RUN <= RUNS; RUN++)); do
    measure before "$BEFORE" "$TARGET-before" "run$RUN"
    measure now "$NOW" "$TARGET" "run$RUN"
    NAMES="${NAMES:+$NAMES,}run$RUN"
done

# Code 1 here is a budget that the old code breaks. Only the new code is judged.
"${PYTHON[@]}" "$BEFORE/scripts/dev/check_bench_regression.py" --collect --runs "$NAMES" \
    --criterion "$OUT/criterion-before" --write "$OUT/before.json" > "$OUT/before.log" 2>&1 \
    || [[ $? -eq 1 ]] || { cat "$OUT/before.log" >&2; stop "the old code has no usable numbers"; }
# pipefail keeps the exit code of the check.
"${PYTHON[@]}" "$NOW/scripts/dev/check_bench_regression.py" --runs "$NAMES" \
    --criterion "$OUT/criterion-now" --write "$OUT/now.json" --baseline "$OUT/before.json" "$@" 2>&1 \
    | tee "$OUT/check.log"
