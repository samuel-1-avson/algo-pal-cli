#!/usr/bin/env bash
# Measures every benchmark of V-06 once and saves the times under a name:
#
#   CRITERION_HOME=<folder> bash scripts/dev/bench.sh <run name>
#
# `check_bench_regression.py` reads them. The five targets are named because
# `cargo bench --workspace -- --save-baseline <name>` always fails: it also
# starts the unit tests of every crate, and their harness does not know the
# option (D-189).
set -euo pipefail

if [[ $# -ne 1 || ! "$1" =~ ^[A-Za-z0-9_-]+$ ]]; then
    echo "Usage: bench.sh <run name>  (letters, digits, - and _)" >&2
    exit 2
fi
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

exec cargo bench \
    -p ap-backtest --bench backtest \
    -p ap-indicators --bench indicators \
    -p ap-oms --bench append_scaling \
    -p ap-risk --bench pre_trade \
    -p ap-tui --bench frame \
    -- --save-baseline "$1" --noplot
