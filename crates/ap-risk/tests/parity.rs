//! Golden parity for the compat pre-trade evaluator (P5-T04).
//!
//! Replays all 200 cases in `fixtures/golden/risk/cases.json.gz`, exported
//! from the reference's `evaluatePreTradeRisk` with `Date.now()` frozen to
//! each case's `evaluatedAt`, and compares:
//!
//! - `approved`, `blocked_reasons` and every check's rule, pass flag and
//!   detail: exactly;
//! - the three USD estimates: after rounding both sides to 8 decimal places,
//!   because the reference computed them in binary doubles
//!   (`1.7999999999999998` for an exact `1.8`);
//! - `evaluated_at`: exactly.
//!
//! The instrument comes from `ap-core`'s registry by `instrumentSymbol`, the
//! port of the reference's `findInstrument`.
//!
//! This test is not behind a `parity` feature: `ap-risk` declares none, and
//! the crate's acceptance runs it with plain `cargo nextest run -p ap-risk`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use ap_core::enums::{EconomicCountry, EventImpact, OrderSide};
use ap_core::instruments::InstrumentRegistry;
use ap_core::money::{Price, Qty};
use ap_core::types::{EconomicEvent, MarketQuote, PortfolioState, RiskEvaluation, RiskPolicy};
use ap_risk::{BlackoutStatus, EvalContext, PreTradeRequest, RequestedMode, evaluate_pre_trade};
use ap_testkit::{GoldenFixtures, deserialize_value};
use jiff::Timestamp;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;
use serde_json::Value;

/// Fixture path relative to `fixtures/golden`.
const RISK_CASES: &str = "risk/cases.json.gz";

/// Number of cases the frozen fixture holds.
const EXPECTED_CASES: usize = 200;

/// Decimal places the USD estimates are compared at.
const ESTIMATE_DP: u32 = 8;

/// Unix milliseconds of the US Non-Farm Payrolls release on 2026-01-02 at
/// 13:30 UTC (the first Friday of January 2026).
const NFP_2026_01_MS: i64 = 1_767_360_600_000;

/// One case's `input`, as the exporter wrote it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CaseInput {
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    evaluated_at: Timestamp,
    instrument_symbol: String,
    order_price: Price,
    policy: RiskPolicy,
    portfolio: PortfolioState,
    qty: Qty,
    quote: MarketQuote,
    reduce_only: bool,
    requested_mode: RequestedMode,
    side: OrderSide,
    spread_bps: Option<f64>,
}

/// The reference calendar's high-impact events that the frozen cases reach.
///
/// The reference generates its calendar from `Date.now()`
/// (`lib/market/calendar.ts`). Every case is evaluated at
/// 2026-01-01T00:00Z, where no high-impact event is within the largest
/// 240-minute half-window, except `block_blackout_window`, which D-004
/// evaluates at the January 2026 NFP release itself. That one event, with
/// the reference's id, title and institution, is therefore the whole table:
/// any other event the reference calendar holds is too far from every
/// frozen `evaluatedAt` to be active.
fn reference_calendar() -> Vec<EconomicEvent> {
    vec![EconomicEvent {
        id: "US-NFP-2026-01".to_owned(),
        title: "US Non-Farm Payrolls & Unemployment Rate (BLS)".to_owned(),
        country: EconomicCountry::Us,
        institution: "U.S. Bureau of Labor Statistics".to_owned(),
        impact: EventImpact::High,
        scheduled_at: Timestamp::from_millisecond(NFP_2026_01_MS).unwrap(),
        affected_assets: ["SPX", "NDX", "EUR/USD", "XAU/USD", "BTC/USD"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        source_url: "https://www.bls.gov/schedule/news_release/empsit.htm".to_owned(),
    }]
}

fn round_estimate(value: Decimal) -> Decimal {
    value.round_dp_with_strategy(ESTIMATE_DP, RoundingStrategy::MidpointAwayFromZero)
}

/// The reference's `REDUCE_ONLY_FLAG` failure text (`lib/engine/risk.ts`).
const REFERENCE_REDUCE_ONLY_FAILURE: &str =
    "Reduce-only specified, but no matching opposite position exists to reduce.";

/// Rewrites the book-scoped reduce-only codes (P0-2) into the reference's one
/// `REDUCE_ONLY_FLAG` row.
///
/// The frozen reference models a single book per account, so it cannot tell a
/// book with no position from a book holding the wrong side: both fail
/// `REDUCE_ONLY_FLAG` with one message. This port distinguishes them on purpose
/// (`REDUCE_ONLY_NO_POSITION` / `REDUCE_ONLY_EXCEEDS_POSITION`, D-REM-6), and
/// the golden cases that hit the flat-book case need the reference's vocabulary
/// back to be comparable at all. Only the *actual* evaluation is normalised, so
/// the new codes are still asserted for real in `tests/book_scope.rs`.
fn as_reference_reduce_only(mut evaluation: RiskEvaluation) -> RiskEvaluation {
    for check in &mut evaluation.checks {
        if check.rule == "REDUCE_ONLY_NO_POSITION" || check.rule == "REDUCE_ONLY_EXCEEDS_POSITION" {
            "REDUCE_ONLY_FLAG".clone_into(&mut check.rule);
            REFERENCE_REDUCE_ONLY_FAILURE.clone_into(&mut check.detail);
        }
    }
    evaluation.blocked_reasons = evaluation
        .checks
        .iter()
        .filter(|item| !item.passed)
        .map(|item| format!("{}: {}", item.rule, item.detail))
        .collect();
    evaluation
}

/// Names the first field where `actual` differs from `expected`, or `None`.
fn first_difference(actual: &RiskEvaluation, expected: &RiskEvaluation) -> Option<String> {
    if actual.approved != expected.approved {
        return Some(format!(
            "approved: actual {} expected {}",
            actual.approved, expected.approved
        ));
    }
    for (index, (got, want)) in actual.checks.iter().zip(&expected.checks).enumerate() {
        if got.rule != want.rule {
            return Some(format!(
                "checks[{index}].rule: actual {:?} expected {:?}",
                got.rule, want.rule
            ));
        }
        if got.passed != want.passed {
            return Some(format!(
                "checks[{index}].passed ({}): actual {} expected {}",
                want.rule, got.passed, want.passed
            ));
        }
        if got.detail != want.detail {
            return Some(format!(
                "checks[{index}].detail ({}): actual {:?} expected {:?}",
                want.rule, got.detail, want.detail
            ));
        }
    }
    if actual.checks.len() != expected.checks.len() {
        return Some(format!(
            "checks.len: actual {} expected {}",
            actual.checks.len(),
            expected.checks.len()
        ));
    }
    if actual.blocked_reasons != expected.blocked_reasons {
        return Some(format!(
            "blocked_reasons: actual {:?} expected {:?}",
            actual.blocked_reasons, expected.blocked_reasons
        ));
    }
    let estimates = [
        (
            "estimated_notional_usd",
            actual.estimated_notional_usd,
            expected.estimated_notional_usd,
        ),
        (
            "estimated_fee_usd",
            actual.estimated_fee_usd,
            expected.estimated_fee_usd,
        ),
        (
            "estimated_slippage_usd",
            actual.estimated_slippage_usd,
            expected.estimated_slippage_usd,
        ),
    ];
    for (field, got, want) in estimates {
        if round_estimate(got) != round_estimate(want) {
            return Some(format!(
                "{field} (rounded to {ESTIMATE_DP} dp): actual {got} expected {want}"
            ));
        }
    }
    if actual.evaluated_at != expected.evaluated_at {
        return Some(format!(
            "evaluated_at: actual {} expected {}",
            actual.evaluated_at, expected.evaluated_at
        ));
    }
    None
}

#[test]
fn compat_evaluator_matches_all_200_golden_risk_cases() {
    let registry = InstrumentRegistry::load().expect("instrument registry loads");
    let calendar = reference_calendar();
    let document = GoldenFixtures::new()
        .read_json(Path::new(RISK_CASES))
        .expect("risk fixture loads");
    let cases = document["output"]
        .as_array()
        .expect("risk fixture output is an array");
    assert_eq!(cases.len(), EXPECTED_CASES, "risk case count");

    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let base = format!("{RISK_CASES}#/output/{index}");
        let case_id = case
            .get("caseId")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{base}: missing caseId"));
        let input: CaseInput =
            deserialize_value(&case["input"], format!("{base}/input")).expect("case input");
        let expected: RiskEvaluation =
            deserialize_value(&case["output"], format!("{base}/output")).expect("case output");
        let instrument = registry
            .get(&input.instrument_symbol)
            .unwrap_or_else(|| panic!("{case_id}: unknown instrument {}", input.instrument_symbol));

        // P0-2: the golden reference models a single book per account, and its
        // portfolio carries one row per instrument, so the account net is the
        // submitting book's position. A multi-book case would have to say which
        // row it came from; the fixture cannot express one.
        let book_position_qty = input
            .portfolio
            .positions
            .iter()
            .filter(|position| position.symbol == input.instrument_symbol)
            .fold(Qty::ZERO, |total, position| {
                total.checked_add(position.qty).unwrap_or(total)
            });
        let request = PreTradeRequest {
            instrument,
            quote: &input.quote,
            portfolio: &input.portfolio,
            book_position_qty,
            policy: &input.policy,
            side: input.side,
            qty: input.qty,
            order_price: input.order_price,
            spread_bps: input.spread_bps,
            reduce_only: input.reduce_only,
            requested_mode: input.requested_mode,
        };
        let blackout = BlackoutStatus::for_policy(&input.policy, input.evaluated_at, &calendar);
        let context = EvalContext::new(input.evaluated_at, blackout);
        let actual = as_reference_reduce_only(evaluate_pre_trade(&request, &context));

        if let Some(difference) = first_difference(&actual, &expected) {
            eprintln!("risk parity mismatch: {case_id}: {difference}");
            failures.push(format!("{case_id}: {difference}"));
        }
    }

    let matched = cases.len() - failures.len();
    eprintln!("risk parity: {matched}/{} cases matched", cases.len());
    assert!(
        failures.is_empty(),
        "{} of {} risk cases differ; first differences:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
    assert_eq!(matched, EXPECTED_CASES);
}

#[test]
fn golden_blackout_case_is_active_only_at_the_frozen_nfp_release() {
    let calendar = reference_calendar();
    let policy = RiskPolicy {
        blackout_window_enabled: true,
        blackout_minutes_before_after: 240,
        ..RiskPolicy::default()
    };
    let at_release = Timestamp::from_millisecond(NFP_2026_01_MS).unwrap();
    let status = BlackoutStatus::for_policy(&policy, at_release, &calendar);
    assert!(status.active);
    assert_eq!(
        status.active_event_title.as_deref(),
        Some("US Non-Farm Payrolls & Unemployment Rate (BLS)")
    );

    let frozen_now = Timestamp::from_millisecond(1_767_225_600_000).unwrap();
    let status = BlackoutStatus::for_policy(&policy, frozen_now, &calendar);
    assert_eq!(status, BlackoutStatus::inactive(240));
}
