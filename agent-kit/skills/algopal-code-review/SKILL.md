---
name: algopal-code-review
description: Review checklist and report format for Algo Pal diffs. The lead agent uses it for self-review before every commit; reviewer subagents use it (read-only) for money, risk, OMS, ledger, security, and agent-permission changes. Produces severity-ranked findings.
version: 1.0.0
metadata:
  hermes:
    tags: [algopal, code-review, quality]
    related_skills: [algopal-rust-engineering, algopal-quant-domain, algopal-safety]
---

# Code review

## How to review

1. Get the diff: `git diff <base>...HEAD`, or `git diff` for uncommitted work. Read the task brief and its acceptance criteria.
2. Read the changed code **in context** (whole functions and callers), not just the hunks.
3. Run the check suite (`algopal-rust-engineering` §10, or the TypeScript equivalents). A failing check is automatically a **blocker**.
4. Walk through the checklist below. Report only real problems, each with evidence: the file and line, plus a concrete failure scenario.

## Checklist

**Correctness**
- Does it do what the task asked, with every acceptance criterion met?
- Edge cases handled: empty input, a single bar, warm-up `None`s, zero volume, zero or negative prices, divide-by-zero, overflow, duplicate or out-of-order timestamps, a reconnect mid-stream.
- Error paths return typed errors with context. No silent `catch` or `let _ =` on fallible I/O.

**Quant and trading** (`algopal-quant-domain`)
- No lookahead: no use of bar `t+1` data at `t`; fills at the next open.
- Money stays `Decimal`, with no float round-trips. Rounding mode is explicit.
- Ledger invariants hold, and a property test covers new event types.
- Risk checks are not weakened. Kill-switch and reduce-only semantics are kept.
- The day roll and time zones are correct across midnight and DST.
- Parity: still green; any new divergence is documented as a DV entry and decision.

**Concurrency**
- Channels are bounded and lag is handled. No blocking calls in async code. No locks held across `.await`.
- Single writer for trading state. Cancellation and shutdown flush state.

**Security** (`algopal-safety`)
- No secrets in code, logs, errors, tests, or output. `SecretString` is used.
- No new network listeners on non-loopback addresses. IPC permissions are correct.
- Untrusted input is never turned into side effects without a tier check and approval.
- The `live` feature is not enabled anywhere.

**Design and maintainability**
- The change matches TARGET_ARCHITECTURE. Crate dependency direction is respected (pure crates stay pure).
- No duplicated logic that already exists elsewhere (for example, a second backtest loop).
- Public items are documented. Names are clear. No dead code, `todo!`, `dbg!`, or commented-out blocks.

**Tests**
- New behavior has tests that would fail without the change. Tests are deterministic (no sleeps, no network, fixed seeds).
- Snapshot changes are intentional and reviewed.

## Report format

```text
VERDICT: APPROVE | APPROVE WITH NITS | CHANGES REQUIRED | BLOCKED
CHECKS: fmt PASS/FAIL · clippy PASS/FAIL · tests PASS/FAIL (n) · parity PASS/FAIL/N/A · deny PASS/FAIL
FINDINGS (most severe first):
  [blocker|major|minor|nit] <file>:<line> — <problem>
     scenario: <inputs/state → wrong result>
     fix: <suggestion>
NOTES: <anything else, including good patterns worth keeping>
```

`blocker` and `major` findings must be fixed before commit. `minor` findings are fixed or logged in the backlog. `nit` is optional.
