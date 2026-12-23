#!/usr/bin/env bash
# Does the code compile and lint for Linux and macOS, on this computer? (V-02)
#
#   bash scripts/dev/plan-gate.sh cross
#   bash scripts/dev/cross-check.sh <folder for the logs>
#
# It finds code that only Windows accepts, before a hosted run does. It runs
# nothing on those systems, so a pass is not the proof that V-02 asks for.
#
# Clippy links nothing, so no compiler and no SDK of those systems is needed:
# where a build script calls a C compiler, cross-standin.rs writes an empty file.
# The Rust half must be there: rustup target add <the two names below>.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
LOGS="${1:?usage: cross-check.sh <folder for the logs>}"

# A folder of its own keeps the empty files away from the real DuckDB build.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/cross"
export CARGO_TERM_COLOR=never
STANDIN="$CARGO_TARGET_DIR/cross-standin.exe"
mkdir -p "$LOGS" "$CARGO_TARGET_DIR/no-sdk"
rustc -O -o "$STANDIN" scripts/dev/cross-standin.rs
export SDKROOT="$CARGO_TARGET_DIR/no-sdk"

FAILED=0
check() {
    local name="$1" log="$LOGS/cross-$1.log" begin=$SECONDS code=0
    shift
    # --locked: a check must not choose other versions of the dependencies.
    cargo clippy --locked --all-targets "$@" -- -D warnings > "$log" 2>&1 || code=$?
    if [[ "$code" -ne 0 ]]; then
        FAILED=1
        grep -E -A 4 '^error' "$log" | head -40 || true
    fi
    echo "[cross-check] $name: exit=$code secs=$((SECONDS - begin)) log=$log"
}

for TARGET in x86_64-unknown-linux-gnu aarch64-apple-darwin; do
    KEY="${TARGET//-/_}"
    export "CC_$KEY=$STANDIN" "CXX_$KEY=$STANDIN" "AR_$KEY=$STANDIN" "RANLIB_$KEY=$STANDIN"
    check "$TARGET" --target "$TARGET" --workspace
    check "$TARGET-parity" --target "$TARGET" -p ap-testkit --features parity
done

if [[ "$FAILED" -ne 0 ]]; then
    echo "[cross-check] FAILED"
    exit 1
fi
echo "[cross-check] compiles and lints for Linux and macOS. Nothing was run there."
