#!/usr/bin/env bash
# Safe Rust build cache auto-cleanup wrapper for git-bash / Linux / macOS.
# Default is --dry-run (safe inspection). Pass --auto or --apply [--prune-pdbs].
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if command -v python3 >/dev/null 2>&1; then
    PY=python3
elif command -v py >/dev/null 2>&1; then
    PY="py -3"
elif command -v python >/dev/null 2>&1; then
    PY=python
else
    echo "ERROR: Python 3 not found on PATH." >&2
    exit 1
fi

# Convert MSYS path (/c/...) to native Windows path for native Python when on Windows.
PY_SCRIPT="$SCRIPT_DIR/cargo-cleanup.py"
if [[ "$PY_SCRIPT" == /[a-zA-Z]/* ]] && command -v cygpath >/dev/null 2>&1; then
    PY_SCRIPT="$(cygpath -m "$PY_SCRIPT")"
fi

exec $PY "$PY_SCRIPT" "$@"
