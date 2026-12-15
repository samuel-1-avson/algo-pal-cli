# Phase 5 — Engine, OMS, Risk and Daemon Closeout (Preliminary)

**Report date:** 2026-12-15 (UTC)
**Status:** PRELIMINARY / SOAK EVIDENCE DEFERRED
**Decision:** `D-138` (owner paused the live soak to continue implementation) · **Backlog:** `B-79` (resume a fresh multi-day soak after implementation)

## 1. Verdict

Phase 5 engineering implementation is **not yet complete**: Gate G1 packages `T-02`, `T-03`, `T-03a`, `T-04`, `T-04a`, `T-05`, `T-06` and `T-07a` remain open, and the 7-day operational reliability evidence is **not established** by this closeout.

The owner explicitly ended the live Run 5 soak on 2026-12-15 to stop blocking implementation work. Run 4 was archived earlier after its own incident; Run 5 has been stopped cleanly and its ledger is preserved read-only. A fresh multi-day soak will run after implementation (tracked as `B-79`). Until that soak completes, the 9.0 / production-reliability claim must not be treated as proven.

## 2. Soak evidence

| Item | Run 4 (`soak-e07c`) | Run 5 (`soak-run5-20261215`) |
| --- | --- | --- |
| State | ARCHIVED read-only after 2026-12-15 incident | ENDED 2026-12-15T22:16:56Z by owner directive (`D-138`) |
| Started | earlier | 2026-12-15T18:03:50Z |
| Ended | 2026-12-15T01:45:00Z (last event) | 2026-12-15T22:16:56Z (clean `daemon stop`) |
| Duration | interrupted | **4h 13m 06s** |
| Events | seq 1..=6182 | **seq 1..=1128** |
| Audit head | preserved in archive | `d1a4556183493a9993776d85a608fdbae9251ba164a7b24e040c37e8f1a69107` |
| Audit verify | archived | **PASS** (`checked 1128 events`, range 1..=1128) |
| Bots | — | 5/5 `RUNNING` at final check; no daemon alerts |
| Supervision | legacy task disabled | `Algo Pal soak supervisor (Run 5)` **disabled** at end; no `algopal*.exe` remains |

The ledger `~/.algopal/soak-run5-20261215/ledger.sqlite` is retained read-only as evidence. The supervisor task was disabled rather than deleted so it can be deliberately re-enabled for the future soak. The frozen run binary remains preserved.

### Final bot comparison (paper vs backtest)

All five bots were within the backtest cost model at closeout (`bots compare --store <run5-ledger>`):

| Bot | Paper net | Backtest net | Difference | Trade agreement |
| --- | ---: | ---: | ---: | --- |
| `btc-trend` | $-27.64 | $-30.25 | $2.61 | 2 same, 0 different |
| `btc-breakout` | $1.10 | $-16.82 | $17.93 | 4 same, 0 different |
| `eth-revert` | $10.30 | $5.95 | $4.35 | 2 same, 0 different; 1 still-open timing difference |
| `eth-momentum` | $-17.28 | $-25.42 | $8.14 | 5 same, 0 different |
| `sol-revert` | $-35.24 | $-45.18 | $9.94 | 6 same, 0 different; 1 paper-only trade |

The full structured comparison is archived at `docs/rust-tui/reports/run5_compare.json`.

## 3. Engineering verification at closeout

- Full gate on `R-03` (`f352501`): **PASS** — fmt, clippy `-D warnings`, doctests, cargo deny, cargo audit; **2,428 passed / 12 skipped**; parity **6/6**.
- Last recorded line coverage baseline (`V-01`): `88.66%` (not re-measured after the research packages).
- Fuzz (`V-03`): seven parser targets, 100,000 executions each, zero crashes.
- Golden fixtures: ~510 files under `fixtures/golden/`.
- Run 5 closeout: `daemon check` reported no alerts before stop; `audit verify` passed after stop; `bots compare` exited 0.

## 4. What remains

- **Gate G1 (Trust Loop):** `T-02` exact per-book/actor budgets, `T-03` restart reconciliation, `T-03a` O(1) append + Phase 5 CLI/governance, `T-04` ledger caller identity (schema v3), `T-04a` TUI order ticket, `T-05` bar fidelity/compaction/feed fixes, `T-06` money-path property tests, `T-07a` backup/restore, DuckDB caps and HTTP 429 pacing.
- **G2:** finish hosted CI (`V-02`, blocked by `DEC-01`), remove pre-D-111 IPC fallback (`V-04`), signed releases (`V-05`), benchmarks (`V-06`).
- **G3–G7:** `R-04`, `O-02`/`O-03`/`O-05`, MCP (`M-01..M-07`), plugins (`P-01..P-05`), multi-venue testnets (`N-01..N-04`).
- **Soak (`B-79`):** after implementation, run a fresh multi-day soak with the expanded bot set and record uptime, reconnects, gap repairs, divergences and incidents here.

## 5. Honest limitations

- No 7-day run has completed; Run 4 was interrupted and Run 5 was deliberately paused at ~4.2 hours.
- No real-money orders, real exchange fills, multi-venue testnets, or user-built bots were exercised.
- Hosted three-OS CI remains blocked by the GitHub Actions billing lock (`DEC-01`); the report does not claim Linux/macOS runtime verification.
- Host paths and secret material are intentionally omitted from this report.
