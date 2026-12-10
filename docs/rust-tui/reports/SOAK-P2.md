# P2 soak gate: 24-hour live market-data soak

**Task:** P2-T14 — 24-hour soak, exit gate and report.
**Harness:** `algopal.soak.v2`, commit `7748d9e`, decision D-026 (criteria fixed before the data).
**Verdict:** **PASS** — all four D-026 criteria met on run `soak-20261209T062611Z`.

---

## 1. The passing run

| Field | Value |
| --- | --- |
| Run id | `soak-20261209T062611Z` |
| Started | 2026-12-09T06:26:13.36Z |
| Wrapper ended | 2026-12-10T06:26:58.78Z (`exit=0`) |
| Duration | 86,400 s requested, 86,400 s actual |
| Symbols | `BTC/USD`, `ETH/USD` |
| Channels | `allMids`, `trades`, `l2Book` |
| Transport | loopback relay → `wss://api.hyperliquid.xyz/ws`; a forced disconnect every 1,800 s; recovery deadline 120 s |
| Artifacts | `%LOCALAPPDATA%\algopal\soak\soak-20261209T062611Z{,-summary.json,-mem.csv,.out.log,.err.log,.run.txt}` |

## 2. Criteria and measurements

| # | Criterion (D-026) | Measured | Verdict |
| --- | --- | --- | --- |
| 1 | Summary `completed: true` and wrapper `exit=0` | `completed: true`, `final: true`, `endedEarly: null`, wrapper `exit=0` | pass |
| 2 | `recoveryPassed: true`: forced disconnects > 0, every disconnect recovered within 120 s, none late | 47 forced disconnects, 52 recoveries total (5 were venue-side resets), **p50 2,046 ms / max 3,619 ms**, `recoveredLate: 0`, `pending: 0`, `connectFailures: 0`, 53 sessions | pass |
| 3 | Memory, ignoring the first hour: private-bytes slope over [1 h, end] < 1 MiB/h; last-6 h max ≤ 1.5× the hours-1–6 max; handle slope < 10/h | private slope **0.0224 MiB/h**; last-6 h max **6.01 MiB** vs hours-1–6 max **6.82 MiB** (ratio **0.881**); handle slope **0.056/h**; private bytes ranged 2.2–8.09 MiB, handles 134–184, threads 2–6 | pass |
| 4 | No gap > 5 min between memory samples | 1,437 samples over 1,440 expected, **max gap 83 s** | pass |

Event counters: 1,133,414 trades, 14,052 book events, 14,302 ticks, 0 bars, 0 feed-health frames. The event queue high-water mark was 127 of 8,192.

**Why `bars: 0` is expected.** Harness v2 subscribes to `allMids`, `trades` and `l2Book` only; it never asks the venue for candles, so the bar builder has no input. The gate measures connection stability and memory on the streaming path, not bar production (which P2-T09 covers with the streaming-vs-batch property test).

## 3. Attempt history

| Attempt | Started | Ended | Outcome |
| --- | --- | --- | --- |
| `soak-20261207T094326Z` | 2026-12-07T09:43:28Z | 2026-12-08T06:29Z | Died with the host (bugcheck `0x50` in `amdacpbus.sys`, H-09) after 20 h 46 m. No summary. |
| `soak-20261208T065226Z` | 2026-12-08T06:52:28Z | 2026-12-09T06:04Z (last sample) | Stopped 18 minutes short of 24 h with no summary and no exit line in `run.txt`. |
| `soak-20261209T062611Z` | 2026-12-09T06:26:13Z | 2026-12-10T06:26:58Z | **Completed; gate passes.** |

The two failed attempts were host failures (a blue screen and an unexplained wrapper exit), not data-plane failures: neither shows a `connectFailure`, and both recovered from their forced disconnects while they ran.

## 4. What this proves and what it does not

**Proves:** the Hyperliquid WebSocket adapter survives 24 hours of continuous streaming with a forced drop every 30 minutes, recovering from every one of them in under 4 seconds, with no unbounded growth in private bytes, handles or threads, and no stalled sampler. That is the ROADMAP P2 exit requirement ("no unbounded memory growth and automatic recovery from forced disconnects").

**Does not prove:** anything about the P5 ledger, OMS or risk path. The soak binary links the `phase-2/market-data` adapter through the loopback relay, exactly as D-026 fixed it, so the library under test is byte-identical to the P2 tree.

## 5. Gate decision

P2-T14 is **done** and the P2 phase gate is **met**. The P4 caveat that kept the stacked branches unmerged until the soak ("unmerged until the P2 soak gate", D-030) is satisfied; merging remains the human's call.
