---
name: algopal-quant-domain
description: Trading and quant correctness rules for Algo Pal. Covers bar and session semantics, no-lookahead backtesting, fills and costs, accounting and ledger invariants, the risk check catalogue and day roll, OMS semantics, research validation (walk-forward, CPCV, DSR), and metric definitions. Load for any work on data, indicators, strategies, backtests, risk, OMS, bots, or analytics.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, quant, trading, risk, backtesting]
    related_skills: [algopal-rust-engineering, algopal-parity-testing, algopal-safety]
---

# Quant and trading correctness rules

These rules come from the audit findings (`docs/audit/AUDIT_REPORT.md` §6) and the target design (`TARGET_ARCHITECTURE.md` §6). When in doubt, choose the conservative, causal, auditable option.

## 1. Bars, sessions, time

- A bar is **closed** when `bar.open_time + timeframe <= now` (venue time). Strategies receive only `BarClosed` events. Intrabar logic is an explicit opt-in flag on the strategy.
- Bars are built from trades and ticks at **session-aware boundaries**. Calendars:
  - `Crypto24x7`
  - `UsEquityRegular` (09:30–16:00 America/New_York, with holidays)
  - `FxWeek` (Sunday 17:00 to Friday 17:00 America/New_York)
  - exchange calendars for indices
- Higher timeframes never straddle a session or a weekend.
- All timestamps are UTC instants. Use time zones only for calendars and day rolls. DST is handled by `jiff` and never hard-coded (audit M12).
- Symbol mapping between venues is an explicit table. **Never fuzzy-match** (audit L3).
- Every data point carries provenance: venue, status (LIVE/DELAYED/STALE/…), receive time, latency, quality score. Never fabricate or forward-fill prices silently.

## 2. Backtest causality

- The signal at bar `t` uses data up to and including the close of `t`. The order fills **at the open of `t+1`**, plus slippage.
- Within a bar, when both the stop and the target could trigger, **assume the stop hit first** (conservative).
- Every indicator is computed causally: a value at `t` depends only on bars `≤ t`. A property test perturbs future bars and asserts past values do not change.
- Warm-up: no signals until `strategy.warmup_bars()` bars are available. Research windows must respect warm-up (§6).
- Costs are always on: maker/taker fees per venue, spread (from L2 when available), slippage model, funding for perps, borrow for shorts.

## 3. Accounting (event-sourced ledger)

- Exact decimals only. Positions are signed (`qty > 0` long, `< 0` short).
- **Invariants**, each property-tested after every event:
  1. `equity = cash + Σ(position.qty × mark × multiplier)` (spot); for perps, `equity = collateral + unrealized PnL`
  2. `Σ fills.qty ≤ order.qty` for every order; fills reference accepted orders only
  3. realized PnL + unrealized PnL + fees + funding reconcile with the change in equity over any event range
  4. per-bot books sum to the account totals
  5. a SELL that opens or extends a short creates a negative position; it never credits cash without a position (audit M6)
- Fees are separate ledger entries, never netted silently into the price.
- Paper account resets start a new **epoch** event. Never delete history.

## 4. Risk

- Port all 16 checks from `lib/engine/risk.ts` with their identifiers:
  - `LIVE_EXECUTION_LOCK`, `GLOBAL_KILL_SWITCH`
  - `REDUCE_ONLY_GUARD`, `REDUCE_ONLY_FLAG`
  - `ECONOMIC_BLACKOUT_WINDOW`, `INSTRUMENT_ELIGIBILITY`, `ORDER_PARAMETERS`
  - `DATA_FRESHNESS`, `SPREAD_THRESHOLD`
  - `MAX_ORDER_NOTIONAL`, `AVAILABLE_CAPITAL`, `LEVERAGE_AND_SHORT_POLICY`
  - `POSITION_CONCENTRATION`, `MAX_OPEN_POSITIONS`
  - `DAILY_LOSS_BREAKER`, `MAX_DRAWDOWN_BREAKER`
- Risk runs at **preview**, again at **confirm** (with fresh data), and **continuously** in-trade.
- **Day roll:** each account has a trading-day time zone (default UTC). At the boundary, emit `DayRolled` and snapshot start-of-day equity exactly once. `DAILY_LOSS_BREAKER` uses that snapshot (audit H2). Test across midnight and both DST transitions.
- Leverage: enforce gross and net leverage caps for real. Shorting is a separate policy flag (audit M7).
- Reduce-only orders that decrease exposure are allowed under the kill switch. Everything that increases exposure is blocked.
- Kill-switch levels are `HALT_NEW`, `FLATTEN`, and `DISCONNECT`. Each one is an audited event.
- Budgets apply per bot and per agent: max notional, max orders per day, max loss per day, and an expiry.

## 5. OMS

- The only door is intent → (approval if required) → confirm → submit. The intent TTL defaults to 120 s.
- State machine: see `TARGET_ARCHITECTURE.md` §6.7. Unit-test every allowed and every forbidden transition.
- Client order IDs are idempotent. Re-confirming a confirmed intent returns the existing order (the web reference already does this).
- Paper matching:
  - limit orders fill only when the price trades through, or touches with an estimated queue position
  - partial fills are allowed
  - stops trigger on the **trade path**, not on poll snapshots
- TWAP and VWAP execute **over time** in an execution-algorithm actor. Never simulate them instantly.
- Positions are per bot (sub-accounts). A bot can only close its own positions; manual orders use the `manual` book (audit M3).

## 6. Research validation defaults (configurable)

| Item | Default |
| --- | --- |
| Minimum history for any reported metric | 500 bars and 30 trades. Below that, show `insufficient sample` |
| Walk-forward train window | ≥ max(5 × warmup, 500 bars) |
| Walk-forward test window | ≥ max(2 × warmup, 200 bars) |
| Purged k-fold / CPCV | k = 6, test groups = 2, embargo = max(1% of sample, warmup) bars, purge overlapping labels |
| Deflated Sharpe Ratio | Count every trial in the experiment (grid size × variants). Promote to paper bot only if DSR ≥ 0.95 |
| Monte Carlo | Stationary bootstrap (mean block length about √n) and trade reshuffle. Seed stored in the experiment record |
| Optimizer | Searches **signal parameters** from `ParamSchema` (audit M8). Prefer the center of stable plateaus over the single best point |

## 7. Metric definitions

- Returns are per-bar simple returns of equity. Log returns only where stated.
- Annualization factor `P` = bars per year **from the session calendar** (for example 1h bars: crypto 8,760; US equities about 1,764 regular-session bars; FX about 6,240).
- Sharpe = `mean(r) / std(r) × √P` with the risk-free rate at 0 by default (configurable).
- Sortino uses downside deviation over returns below 0.
- CAGR = `(E_end / E_start)^(1 / years) − 1`, where `years` = elapsed time ÷ 365.25 days (fixes DV-02).
- Max drawdown is measured on the equity curve, peak to trough, in percent.
- PSR and DSR follow Bailey & López de Prado: use sample skewness and kurtosis, and the number of trials for DSR.
- Every metric that shows a "confidence" must be calibrated (Brier score, reliability) or labeled "signal strength" (audit M9).

## 8. Things never to port from the reference

- forming-bar signals
- 24/7 annualization for every asset
- fuzzy symbol matching
- 4h bars built by index grouping
- tail-aligned correlation
- REAL or float money
- truncated history arrays
- audit deletion on reset
- signal parameters ignored by the optimizer
- an uncalibrated "confidence" percentage
