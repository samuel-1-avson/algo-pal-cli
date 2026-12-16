//! Property tests for `ap-core` exact money, notional, and lot-sizing invariants (`T-06`).
//!
//! Deterministic fixed seeds keep CI failures directly reproducible; every test
//! name contains `proptest` so the Plan v2 `T-06` filter executes the full suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_core::instruments::InstrumentRegistry;
use ap_core::money::{Currency, Money, Price, Qty};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;

/// Fixed seed recorded for deterministic CI reproduction (`T-06`).
const SEED_CORE: u64 = 0x5EED_0601;

fn cfg(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(SEED_CORE),
        ..ProptestConfig::default()
    }
}

fn btc_instrument() -> ap_core::types::Instrument {
    InstrumentRegistry::load()
        .expect("embedded registry")
        .get("BTC/USD")
        .expect("BTC/USD present")
        .clone()
}

proptest! {
    #![proptest_config(cfg(256))]

    /// `Instrument::is_whole_lots` (§2.2) accepts every positive integer multiple
    /// of `lot_size` and rejects every quantity strictly between consecutive lots.
    #[test]
    fn proptest_is_whole_lots_exact_multiples_and_non_multiples(
        lot_scale in 0_u32..=4,
        lot_mantissa in 1_i64..=25,
        whole_count in 1_i64..=500,
        frac_numerator in 1_i64..=9,
    ) {
        let mut inst = btc_instrument();
        let lot_dec = Decimal::new(lot_mantissa, lot_scale);
        inst.lot_size = Qty::try_from(lot_dec).expect("valid lot size");

        let exact = Qty::try_from(lot_dec * Decimal::from(whole_count)).expect("exact qty");
        prop_assert!(
            inst.is_whole_lots(exact),
            "seed={SEED_CORE:#x}: exact multiple {exact} of lot {lot_dec} must pass"
        );

        // Add strictly fractional sub-lot offset: (frac_numerator / 10) * lot_dec.
        let sub_lot = lot_dec * Decimal::new(frac_numerator, 1);
        let non_multiple_dec = lot_dec * Decimal::from(whole_count) + sub_lot;
        if non_multiple_dec % lot_dec != Decimal::ZERO {
            let non_multiple = Qty::try_from(non_multiple_dec).expect("non-multiple qty");
            prop_assert!(
                !inst.is_whole_lots(non_multiple),
                "seed={SEED_CORE:#x}: non-multiple {non_multiple} of lot {lot_dec} must fail"
            );
        }

        // Zero lot_size is non-tradable (`is_multiple` requires step > 0) and never divides by zero.
        inst.lot_size = Qty::ZERO;
        prop_assert!(!inst.is_whole_lots(exact));
        prop_assert!(!inst.is_whole_lots(Qty::ZERO));
    }

    /// Exact `Money` addition is commutative, associative, and invertible with zero
    /// rounding leakage across arbitrary decimal scales.
    #[test]
    fn proptest_money_addition_commutativity_associativity_and_inverse(
        a_cents in -10_000_000_i64..=10_000_000,
        b_cents in -10_000_000_i64..=10_000_000,
        c_cents in -10_000_000_i64..=10_000_000,
        scale in 0_u32..=6,
    ) {
        let a = Money::new(Decimal::new(a_cents, scale), Currency::Usd).expect("a");
        let b = Money::new(Decimal::new(b_cents, scale), Currency::Usd).expect("b");
        let c = Money::new(Decimal::new(c_cents, scale), Currency::Usd).expect("c");

        let ab = a.checked_add(b).expect("a+b");
        let ba = b.checked_add(a).expect("b+a");
        prop_assert_eq!(ab, ba);

        let ab_c = ab.checked_add(c).expect("(a+b)+c");
        let a_bc = a.checked_add(b.checked_add(c).expect("b+c")).expect("a+(b+c)");
        prop_assert_eq!(ab_c, a_bc);

        let recovered = ab.checked_sub(b).expect("(a+b)-b");
        prop_assert_eq!(recovered, a);
    }

    /// `Price * Qty` notional stays exact, non-negative, and monotonic in both
    /// price and quantity.
    #[test]
    fn proptest_price_times_qty_notional_exact_and_monotonic(
        p1 in 1_i64..=200_000,
        dp in 0_i64..=10_000,
        q1 in 1_i64..=50_000,
        dq in 0_i64..=5_000,
    ) {
        let price1 = Price::try_from(Decimal::new(p1, 2)).expect("p1");
        let price2 = Price::try_from(Decimal::new(p1 + dp, 2)).expect("p2");
        let qty1 = Qty::try_from(Decimal::new(q1, 4)).expect("q1");
        let qty2 = Qty::try_from(Decimal::new(q1 + dq, 4)).expect("q2");

        let n11 = Money::notional(price1, qty1, Currency::Usd).expect("n11");
        let n21 = Money::notional(price2, qty1, Currency::Usd).expect("n21");
        let n22 = Money::notional(price2, qty2, Currency::Usd).expect("n22");

        prop_assert_eq!(n11.amount(), price1.amount() * qty1.amount());
        prop_assert!(n21.amount() >= n11.amount());
        prop_assert!(n22.amount() >= n21.amount());

        let zero_notional = Money::notional(price1, Qty::ZERO, Currency::Usd).expect("zero");
        prop_assert_eq!(zero_notional.amount(), Decimal::ZERO);
    }

    /// Every `Price`, `Qty`, and `Money` round-trips cleanly through `Display`,
    /// `FromStr`, and `serde_json` without precision loss.
    #[test]
    fn proptest_price_qty_money_display_parse_roundtrip(
        p_raw in 1_i64..=999_999_999,
        q_raw in 0_i64..=999_999_999,
        m_raw in -999_999_999_i64..=999_999_999,
        scale in 0_u32..=6,
    ) {
        let p = Price::try_from(Decimal::new(p_raw, scale)).expect("p");
        let q = Qty::try_from(Decimal::new(q_raw, scale)).expect("q");
        let m = Money::new(Decimal::new(m_raw, scale), Currency::Usd).expect("m");

        let p2: Price = p.to_string().parse().expect("parse p");
        let q2: Qty = q.to_string().parse().expect("parse q");
        let p_json: Price = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        let q_json: Qty = serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
        let m_json: Money = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();

        prop_assert_eq!(p, p2);
        prop_assert_eq!(q, q2);
        prop_assert_eq!(p, p_json);
        prop_assert_eq!(q, q_json);
        prop_assert_eq!(m, m_json);
    }
}
