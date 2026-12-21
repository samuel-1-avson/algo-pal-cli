# Phase 5 — Engine, OMS, Risk and Daemon Closeout (Preliminary)

**Report date:** 2026-12-15 (UTC); Run 4 archive verification added 2026-12-21 (UTC)
**Status:** PRELIMINARY / SOAK EVIDENCE DEFERRED
**Decision:** `D-138` (owner paused the live soak to continue implementation) · **Backlog:** `B-79` (resume a fresh multi-day soak after implementation)

## 1. Verdict

Phase 5 engineering implementation advanced after this report was first published: Gate G1 (Trust Loop) closed on 2026-12-16 (10/10 packages, last code commit `5c7887e`), and 23 of 45 core packages are complete as of `O-02` (`6ff70f8`). The 7-day operational reliability evidence is **not established** by either soak: Run 4 ended after its 2026-12-15 incident (22 h 15 min in) and Run 5 was deliberately paused by the owner after 4 h 13 min. At the pre-approved `T-01` slot on 2026-12-21, the Run 4 archive was verified read-only — its audit chain is intact over 6,182 events and 5/5 bots are within the backtest cost model — and its legacy hourly check task was removed. A fresh multi-day soak will run after implementation (tracked as `B-79`). Until that soak completes, the 9.0 / production-reliability claim must not be treated as proven.

## 2. Soak evidence

| Item | Run 4 (`soak-e07c`) | Run 5 (`soak-run5-20261215`) |
| --- | --- | --- |
| State | ARCHIVED read-only after 2026-12-15 incident; verified 2026-12-21 | ENDED 2026-12-15T22:16:56Z by owner directive (`D-138`) |
| Started | 2026-12-14T03:29:57Z (after restart) | 2026-12-15T18:03:50Z |
| Ended | 2026-12-15T01:45:00Z (last event) | 2026-12-15T22:16:56Z (clean `daemon stop`) |
| Duration | 22 h 15 m (interrupted) | **4h 13m 06s** |
| Events | seq 1..=6182 | **seq 1..=1128** |
| Audit head | `8f1b6ce6e629606f0b2cd0e53c94fac3078a5ab4c9001656add89a90c59e96cd` | `d1a4556183493a9993776d85a608fdbae9251ba164a7b24e040c37e8f1a69107` |
| Audit verify | **PASS** 2026-12-21 (`checked 6182 events`, range 1..=6182) | **PASS** (`checked 1128 events`, range 1..=1128) |
| Bots | 5/5 within cost model at 2026-12-21 comparison | 5/5 `RUNNING` at final check; no daemon alerts |
| Supervision | legacy task `Algo Pal daemon check (7-day run)` **removed** 2026-12-21 | `Algo Pal soak supervisor (Run 5)` **disabled** at end; no `algopal*.exe` remains |

The ledger `~/.algopal/soak-run5-20261215/ledger.sqlite` is retained read-only as evidence. The supervisor task was disabled rather than deleted so it can be deliberately re-enabled for the future soak. The frozen run binary remains preserved. Run 4's archive `~/.algopal/soak-e07c` is likewise retained read-only; it was never resumed, and its ledger, WAL, bots file and history were left unmodified by the closeout checks.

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

### Run 4 archive verification (2026-12-21)

At the pre-approved `T-01` slot (`2026-12-21T03:30Z` or later, `D-121`), the archived Run 4 ledger and bot registry were checked on a byte-identical scratch copy, using the frozen binaries from the run, so `soak-e07c` itself was never opened for writing:

- `audit verify --store <run4-copy>/ledger.sqlite` (`algopal-20261214T0324Z-3b0ed0e-b68.exe`, the Run 4 binary): **exit 0** — `checked 6182 events`, `verified range 1..=6182`, `head seq 6182 8f1b6ce6e629606f0b2cd0e53c94fac3078a5ab4c9001656add89a90c59e96cd`.
- `bots compare --store <run4-copy>/ledger.sqlite --json` (`algopal-20261214T0357Z-compare.exe`): **exit 0**, `status: "ok"`, `withinCosts: true` for 5/5 bots. This CLI has no `--all` flag; omitting bot IDs compares every bot of the ledger (the plan's `--all` shorthand was adapted to the real schema).

| Bot | Paper net | Backtest net | Difference | Within cost model |
| --- | ---: | ---: | ---: | --- |
| `btc-trend` | $-226.12 | $-213.23 | $-12.89 | yes |
| `btc-breakout` | $-198.02 | $-236.09 | $38.06 | yes |
| `eth-revert` | $-195.26 | $-206.91 | $11.66 | yes |
| `eth-momentum` | $-229.35 | $-216.93 | $-12.42 | yes |
| `sol-revert` | $-69.96 | $-59.30 | $-10.67 | yes |

The full structured comparison is archived at `docs/rust-tui/reports/run4_compare.json` (host path redacted). The comparison ran six days after the last Run 4 event: of the 10,118 closed bars since bot creation, 1,153 were seen live and 3,831 were missing from stored history and no longer retained by the venue, so trades in those missing bars could not be compared. The scheduled task `Algo Pal daemon check (7-day run)` (already Disabled since the incident) was deleted after the deadline; `Algo Pal soak supervisor (Run 5)` and `Algo Pal supervisor probe` were left untouched, and the `soak-e07c` files still match their pre-check SHA-256 hashes.

## 3. Engineering verification at closeout

- Last full gate, 2026-12-16 on `O-02` (`6ff70f8`): **PASS** — fmt, clippy `-D warnings`, doctests, cargo deny, cargo audit; **2,570 passed / 12 skipped**; parity **6/6**. (At the original 2026-12-15 publication the latest gate was `R-03` `f352501`: 2,428 passed / 12 skipped.)
- Gate G1 (Trust Loop) closed 2026-12-16: all 10 packages (`T-00a`, `T-01`–`T-07a`) complete; 23 of 45 core packages complete overall.
- Last recorded line coverage baseline (`V-01`): `88.66%` (not re-measured after the research packages).
- Fuzz (`V-03`): seven parser targets, 100,000 executions each, zero crashes.
- Golden fixtures: ~510 files under `fixtures/golden/`.
- Run 4 archive verification (2026-12-21): `audit verify` PASS over 6,182 events; `bots compare` 5/5 within the cost model.
- Run 5 closeout: `daemon check` reported no alerts before stop; `audit verify` passed after stop; `bots compare` exited 0.

## 4. What remains

- **Gate G1 (Trust Loop):** closed 2026-12-16 (10/10 packages).
- **G2:** finish hosted CI (`V-02`, blocked by `DEC-01`), remove the pre-D-111 IPC fallback (`V-04`, `B-76`), signed releases (`V-05`), performance regression gate (`V-06`).
- **G3:** `R-04` shadow-mode strategy arena (+ optional `R-05`).
- **G4:** `O-05` versioned mdBook documentation site (waits on `V-05`); `O-01`–`O-04` are done.
- **G5:** audited MCP platform `M-01..M-07` (+ optional `M-08`).
- **G6:** WASM plugin host and plugin packages `P-01..P-05` (`P-00a` done).
- **G7:** multi-venue testnet adapters `N-01..N-04` (owner approval required before any external order).
- **Soak (`B-79`):** after implementation, run a fresh multi-day soak with the expanded bot set and record uptime, reconnects, gap repairs, divergences and incidents here.

## 5. Honest limitations

- No 7-day run has completed; Run 4 was interrupted at ~22 h 15 min and Run 5 was deliberately paused at ~4.2 hours.
- Run 4's comparison ran six days after its last event; 3,831 of the 10,118 closed bars since bot creation were missing from stored history and no longer retained by the venue, so trades in those bars could not be compared.
- No real-money orders, real exchange fills, multi-venue testnets, or user-built bots were exercised.
- Hosted three-OS CI remains blocked by the GitHub Actions billing lock (`DEC-01`); the report does not claim Linux/macOS runtime verification.
- Host paths and secret material are intentionally omitted from this report.
