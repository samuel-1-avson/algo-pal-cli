---
name: algopal-oms-risk-hardening
description: Harden Algo Pal OMS, risk, store, IPC, and CLI kill paths.
version: 1.0.0
platforms: [linux, macos, windows]
metadata:
  hermes:
    tags: [algopal, oms, risk, ipc, daemon, security]
    related_skills: [algopal-rust-engineering, algopal-quant-domain, algopal-safety, algopal-code-review]
---

# Algo Pal OMS, Risk, Store & Daemon Hardening

Guided engineering rules for subagents executing Waves W1, W2, W4 (`REM-T14`), and W6 (`REM-T19`) across `ap-api`, `ap-cli`, `ap-oms`, `ap-risk`, and `ap-store`.

## When to Use

- Implementing `REM-T03`, `REM-T04`, `REM-T05`, `REM-T06`, `REM-T07`, `REM-T08`, `REM-T14`, or `REM-T19`.
- Touching local daemon IPC, kill switches, CLI stub exit codes, pre-trade risk math, order lifecycle events, bracket validation, perpetual funding accrual, or projection validation.
- **Don't use for:** `ap-data`, `ap-strategy`, `ap-config`, `ap-indicators`, or `ap-tui` fixes — use `algopal-data-dsl-tui-hardening` instead.

## Non-Negotiable Domain Invariants

1. **Exact decimal math only (`ap_core::{Price, Qty, Money}`).** Never convert prices, quantities, notional, margin, or funding fees to `f64`. Use checked `rust_decimal` ops and fail closed on overflow.
2. **Per-book isolation on `reduce_only`.** `reduce_only` MUST evaluate against the submitting book's own signed open position (`book_position_qty`), NEVER the account-wide net position. A zero-position book cannot reduce another book's position; a reducing order larger than `book_position_qty.abs()` is NOT purely reducing and must be rejected.
3. **Worst-case limit-price risk sizing.** For `OrderType::Limit` and `OrderType::StopLimit`, evaluate notional and margin at worst-case price (`limit_price.max(quote_price)` for buy notional/capital; fail closed if `limit_price` is absent or `<= 0`) in BOTH `preview()` and `confirm()`.
4. **Always apply `spec.contract_multiplier`.** Notional = `qty * price * spec.contract_multiplier`. Apply it uniformly in `MAX_ORDER_NOTIONAL`, `MAX_GROSS_LEVERAGE`, net exposure, and initial margin — for BOTH long and short opening orders.
5. **Single-transaction event atomicity.** Multi-event commands like `OmsService::preview` MUST commit all emitted events (`[IntentCreated, IntentApprovalRequested]` or `[IntentCreated, IntentRejected]`) inside one SQLite `append_batch` transaction so crashes never orphan intents or burn `client_order_id`.
6. **Checkpoint-based funding/borrow accrual.** Settle all crossed 8-hour funding boundaries against the pre-fill position BEFORE mutating position size on a fill; track `last_funding_checkpoint_ms` independently of fill timestamps.
7. **Distinguish bracket stop-loss vs take-profit legs.** Stop-loss uses `StopLoss`/`StopLimit`; take-profit accepts `OrderType::Limit` with a positive `limit_price` (and verifies directional ordering vs entry price).
8. **Single writer via authenticated local IPC.** When a daemon owns the ledger store, ALL mutating CLI commands (`order`, `mark`, `kill halt/flatten/resume`, `daemon stop`) MUST route through the daemon's authenticated IPC endpoint (owner-only permissions + per-session nonce; Unix `0o600` + peer UID check; Windows `reject_remote_clients(true)` + owner-only DACL / nonce). Never bypass `unsafe_code = "forbid"`.
9. **Rehydrate resting orders on daemon boot.** On startup, replay all non-terminal orders (`Submitted`, `Accepted`, `PartiallyFilled`) from `Projection` into `PaperVenue` idempotently so offline-submitted and surviving resting orders continue matching after restarts.
10. **Honest CLI failure semantics.** Unimplemented `Outcome::Stub` commands MUST exit non-zero and emit `"ok": false` in `--json` mode. Never report `"ok": true` for unexecuted stubs.

## Procedure

1. **Read the exact audit-referenced lines first** with `read_file` before editing any symbol (`kill.rs:115-154`, `ipc.rs:265-329`, `service/mod.rs:582-626,1610-1635,2111-2131`, `algo/bracket.rs:85-139`, `eval.rs:247-266,498`, `projection/mod.rs:305-334`).
   - Completion criterion: Every affected call path and sibling call site is mapped before writing code.
2. **Write the failing regression test first** reproducing the exact P0/P1 exploit or crash (e.g., cross-book `reduce_only` short bypass, high `limit_price` on confirm, bracket `Limit` take-profit, micro-fill across 8h funding boundary, unauthenticated IPC client, `--book` kill switch).
   - Completion criterion: Test clearly fails on pre-fix behavior (or demonstrates the missing behavior).
3. **Apply the minimal, invariant-preserving fix** strictly inside your brief's `YOU OWN` paths.
   - Preserve `unsafe_code = "forbid"`, `#![deny(clippy::unwrap_used, expect_used, panic)]`, and exact wire-format enums.
   - Completion criterion: All new and existing tests pass with zero warnings.
4. **Verify formatting, clippy, and crate + parity tests.**
   - Run `cargo fmt -p <crate> -- --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, and `cargo nextest run -p <crate>`.
   - If you touched `ap-risk`, `ap-oms`, or `ap-store`, also verify `cargo nextest run -p ap-testkit --features parity`.
   - Completion criterion: All commands exit `0` and full output tails are included in your handoff report.

## Pitfalls

- **CLI `order preview --price` masking `OmsService::evaluate_risk`:** The CLI passes `--price` as a preview quote override, hiding `P0-3` during preview while `confirm()` re-reads the store mark. Always test `OmsService::preview` + `confirm` directly with a low quote mark and high `limit_price`.
- **Silent `--book` drop in `kill.rs`:** Confirm `--book` is validated, transmitted across IPC, applied in `set_kill_switch`, AND verified to block only that book while leaving other books unaffected.
- **Double-rehydration on daemon restart:** Ensure `rehydrate_open_orders` computes remaining open qty (`order.qty - order.filled_qty`) and skips already-terminal or already-registered orders.
- **JSON-RPC 2.0 error code ranges:** Standard protocol errors stay strictly `-32700..-32603`; application/domain errors stay in `-32000..-32099`.
- **Never weaken a risk test to make CI green:** Fix the code or the broken expectation only when the audit spec explicitly defines the new invariant.

## Verification

- Every P0/P1 defect owned by the task has a dedicated regression test named after the behavior (e.g., `rejects_cross_book_reduce_only_short_bypass`).
- `cargo fmt -p <crate> -- --check` -> exit `0`.
- `cargo clippy -p <crate> --all-targets -- -D warnings` -> exit `0`.
- `cargo nextest run -p <crate>` (and `-p ap-testkit --features parity` when quant/OMS/risk changed) -> exit `0`.
- `git diff --stat` contains only files listed in `YOU OWN`.
