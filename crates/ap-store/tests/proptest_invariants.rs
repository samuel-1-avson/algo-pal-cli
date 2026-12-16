//! Property tests for `ap-store` optimistic-concurrency appends (`append_after`),
//! exact equity conservation across closed round trips (long & short), UTC
//! day-roll accounting, and replay determinism (`T-06`).
//!
//! Deterministic fixed seeds keep CI failures directly reproducible; every test
//! name contains `proptest` so the Plan v2 `T-06` filter executes the full suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use ap_core::enums::{Actor, OrderSide};
use ap_core::ledger::{BookId, KillSwitchLevel, LedgerEvent};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_store::projection::Projection;
use ap_store::{EventStore, StoreError};
use jiff::civil::Date;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;

use common::kit::{Harness, SPOT, Ticket, fill_id, intent_id, money, order_id, specs};
use common::{TempDir, account, entry, usd};

/// Fixed seed recorded for deterministic CI reproduction (`T-06`).
const SEED_STORE: u64 = 0x5EED_0603;

fn cfg(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(SEED_STORE),
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(cfg(64))]

    /// `EventStore::append_after` (§2.2) enforces optimistic concurrency on
    /// `expected_seq`: matching heads commit atomically, stale heads fail with
    /// `StoreError::HeadMoved` without mutating the log, and `verify()` passes.
    #[test]
    fn proptest_append_after_optimistic_concurrency_and_chain_integrity(
        batches in prop::collection::vec((0_usize..=4, any::<bool>()), 1..12),
    ) {
        let dir = TempDir::new("proptest-append-after");
        let mut store = EventStore::open(dir.db()).expect("open");
        let mut expected_seq = 0_u64;
        let mut tick = 0_i64;

        for (batch_len, use_matching_head) in batches {
            let mut entries = Vec::with_capacity(batch_len);
            for _ in 0..batch_len {
                tick += 1_000;
                entries.push(entry(
                    tick,
                    LedgerEvent::CashDeposited {
                        book: BookId::Manual,
                        amount: usd("100"),
                    },
                ));
            }

            if batch_len == 0 {
                // Empty batch is always an idempotent no-op.
                let out = store.append_after(expected_seq, &entries).expect("empty");
                prop_assert!(out.is_empty());
                prop_assert_eq!(store.head().unwrap().seq, expected_seq);
                continue;
            }

            if use_matching_head {
                let before_head = store.head().unwrap();
                let stored = store.append_after(expected_seq, &entries).expect("matching head");
                prop_assert_eq!(stored.len(), batch_len);
                prop_assert_eq!(stored[0].seq, before_head.seq + 1);
                expected_seq += u64::try_from(batch_len).unwrap();
                prop_assert_eq!(store.head().unwrap().seq, expected_seq);
            } else {
                let wrong = expected_seq.saturating_add(1);
                let before = store.head().unwrap();
                let err = store.append_after(wrong, &entries).unwrap_err();
                prop_assert!(
                    matches!(err, StoreError::HeadMoved { expected, found } if expected == wrong && found == expected_seq),
                    "seed={:#x}: expected HeadMoved({}, {}), got {:?}",
                    SEED_STORE,
                    wrong,
                    expected_seq,
                    err
                );
                prop_assert_eq!(store.head().unwrap(), before);
            }
        }

        store.verify().expect("chain intact");
        prop_assert_eq!(store.len().unwrap(), expected_seq);
    }

    /// Invariant: exact equity conservation across arbitrary closed long & short
    /// round trips with multiple partial entry/exit fills and exact fees.
    ///
    /// After closing completely flat (`position == 0`):
    /// `final_equity == initial_cash + realized_pnl - total_fees`,
    /// `final_cash == final_equity`, and `realized_pnl == signed(exit - entry)`.
    #[test]
    fn proptest_equity_conserved_across_closed_round_trips_long_and_short(
        initial_cash in 500_000_i64..=2_000_000,
        go_long in any::<bool>(),
        entry_fills in prop::collection::vec((100_i64..=2_000, 10_000_i64..=80_000, 0_i64..=5_000), 1..=5),
        exit_prices in prop::collection::vec((10_000_i64..=80_000, 0_i64..=5_000), 1..=5),
    ) {
        let mut h = Harness::opened(&initial_cash.to_string());
        h.apply(
            Actor::System,
            LedgerEvent::DayRolled {
                trading_day: Date::constant(2026, 1, 1),
                timezone: "UTC".to_owned(),
                start_of_day_equity: money(Decimal::from(initial_cash)),
            },
        );
        let entry_side = if go_long { OrderSide::Buy } else { OrderSide::Sell };
        let exit_side = if go_long { OrderSide::Sell } else { OrderSide::Buy };

        let mut total_qty = Decimal::ZERO;
        let mut total_entry_notional = Decimal::ZERO;
        let mut total_fees = Decimal::ZERO;

        for (qty_milli, px_usd, fee_cents) in entry_fills {
            let q_dec = Decimal::new(qty_milli, 3);
            let p_dec = Decimal::from(px_usd);
            let fee_dec = Decimal::new(fee_cents, 2);
            let id = h.next_id();
            let ticket = Ticket {
                book: BookId::Manual,
                intent_id: intent_id(id),
                order_id: order_id(id),
                symbol: SPOT.to_owned(),
                side: entry_side,
                qty: Qty::try_from(q_dec).unwrap(),
            };
            let fid = fill_id(h.next_id());
            let fill = ticket.fill(
                fid,
                Qty::try_from(q_dec).unwrap(),
                Price::try_from(p_dec).unwrap(),
                fee_dec,
            );
            h.submit(&ticket);
            h.accept(&ticket);
            h.apply(
                Actor::Operator,
                LedgerEvent::OrderFilled {
                    book: BookId::Manual,
                    fill: Box::new(fill),
                },
            );
            if fee_dec > Decimal::ZERO {
                h.apply(
                    Actor::Operator,
                    LedgerEvent::FeeCharged {
                        book: BookId::Manual,
                        order_id: ticket.order_id,
                        fill_id: fid,
                        amount: money(fee_dec),
                    },
                );
                total_fees += fee_dec;
            }
            total_qty += q_dec;
            total_entry_notional += q_dec * p_dec;
        }

        // Split total_qty across exit_prices so final fill closes flat to exact zero.
        let n_exits = exit_prices.len();
        let mut remaining = total_qty;
        let mut total_exit_notional = Decimal::ZERO;

        for (idx, (px_usd, fee_cents)) in exit_prices.into_iter().enumerate() {
            if remaining == Decimal::ZERO {
                break;
            }
            let slice_q = if idx + 1 == n_exits {
                remaining
            } else {
                let step = (remaining / Decimal::from(n_exits - idx)).round_dp(3);
                if step <= Decimal::ZERO {
                    remaining
                } else {
                    step.min(remaining)
                }
            };
            let p_dec = Decimal::from(px_usd);
            let fee_dec = Decimal::new(fee_cents, 2);
            let id = h.next_id();
            let ticket = Ticket {
                book: BookId::Manual,
                intent_id: intent_id(id),
                order_id: order_id(id),
                symbol: SPOT.to_owned(),
                side: exit_side,
                qty: Qty::try_from(slice_q).unwrap(),
            };
            let fid = fill_id(h.next_id());
            let fill = ticket.fill(
                fid,
                Qty::try_from(slice_q).unwrap(),
                Price::try_from(p_dec).unwrap(),
                fee_dec,
            );
            h.submit(&ticket);
            h.accept(&ticket);
            h.apply(
                Actor::Operator,
                LedgerEvent::OrderFilled {
                    book: BookId::Manual,
                    fill: Box::new(fill),
                },
            );
            if fee_dec > Decimal::ZERO {
                h.apply(
                    Actor::Operator,
                    LedgerEvent::FeeCharged {
                        book: BookId::Manual,
                        order_id: ticket.order_id,
                        fill_id: fid,
                        amount: money(fee_dec),
                    },
                );
                total_fees += fee_dec;
            }
            remaining -= slice_q;
            total_exit_notional += slice_q * p_dec;
        }

        prop_assert_eq!(remaining, Decimal::ZERO);
        let manual = h
            .state()
            .ledger
            .books
            .get(&BookId::Manual)
            .expect("manual book");
        prop_assert!(manual.positions.is_empty(), "position must be flat after round trip");

        let expected_realized = if go_long {
            total_exit_notional - total_entry_notional
        } else {
            total_entry_notional - total_exit_notional
        };
        let expected_equity = Decimal::from(initial_cash) + expected_realized - total_fees;

        prop_assert_eq!(
            manual.realized_pnl,
            expected_realized,
            "seed={:#x}: realized PnL mismatch",
            SEED_STORE
        );
        prop_assert_eq!(
            manual.fees,
            total_fees,
            "seed={:#x}: fees mismatch",
            SEED_STORE
        );
        prop_assert_eq!(
            manual.cash,
            expected_equity,
            "seed={:#x}: final cash must equal initial + realized - fees",
            SEED_STORE
        );

        let port = h.projection.to_portfolio_state(&account()).expect("portfolio");
        prop_assert_eq!(port.equity_usd, expected_equity);
        prop_assert_eq!(port.unrealized_pnl_usd, Decimal::ZERO);
    }

    /// Invariant: UTC `DayRolled` events in `Projection` accept strictly advancing
    /// dates, reject duplicate or backwards dates without mutating state, and
    /// preserve exact equity across every roll.
    #[test]
    fn proptest_utc_day_roll_projection_never_double_counts_daily_baseline(
        day_deltas in prop::collection::vec((-2_i8..=3_i8, 0_i64..=5_000_i64), 1..20),
    ) {
        let mut h = Harness::opened("100000");
        let epoch_day = Date::constant(2026, 1, 1);
        let mut cur_day = epoch_day;
        let mut last_accepted_day: Option<Date> = None;
        let mut total_deposits = Decimal::from(100_000);
        let mut clock_day_offset: i64 = 0;

        for (delta, deposit_usd) in day_deltas {
            if deposit_usd > 0 {
                h.apply(
                    Actor::Operator,
                    LedgerEvent::CashDeposited {
                        book: BookId::Manual,
                        amount: Money::new(Decimal::from(deposit_usd), Currency::Usd).unwrap(),
                    },
                );
                total_deposits += Decimal::from(deposit_usd);
            }

            let candidate = if delta >= 0 {
                cur_day.checked_add(jiff::Span::new().days(i64::from(delta))).unwrap()
            } else {
                cur_day.checked_sub(jiff::Span::new().days(i64::from(-delta))).unwrap()
            };
            let candidate = candidate.max(epoch_day);
            cur_day = candidate;

            // Advance the monotonic ledger clock whenever candidate moves past
            // the current wall-clock UTC day (keeping timestamps strictly monotonic).
            let days_from_epoch = epoch_day.until(candidate).unwrap().get_days();
            if i64::from(days_from_epoch) > clock_day_offset {
                let advance_days = i64::from(days_from_epoch) - clock_day_offset;
                h.skip(advance_days * 86_400_000);
                clock_day_offset = i64::from(days_from_epoch);
            }

            let ev = LedgerEvent::DayRolled {
                trading_day: candidate,
                timezone: "UTC".to_owned(),
                start_of_day_equity: Money::new(total_deposits, Currency::Usd).unwrap(),
            };
            let res = h.try_apply(Actor::System, ev);
            let should_accept = last_accepted_day.is_none_or(|prev| candidate > prev);
            if should_accept {
                prop_assert!(res.is_ok(), "strictly advancing date {} must be accepted: {:?}", candidate, res);
                last_accepted_day = Some(candidate);
                let day = h.state().ledger.day.as_ref().expect("day recorded");
                prop_assert_eq!(day.trading_day, candidate);
                prop_assert_eq!(day.start_of_day_equity, total_deposits);
            } else {
                prop_assert!(res.is_err(), "duplicate or backwards date {} must be rejected", candidate);
                prop_assert_eq!(
                    h.state().ledger.day.as_ref().map(|d| d.trading_day),
                    last_accepted_day
                );
            }

            if last_accepted_day.is_some() {
                let port = h.projection.to_portfolio_state(&account()).expect("portfolio");
                prop_assert_eq!(port.equity_usd, total_deposits);
            }
        }
    }

    /// Invariant: replaying an `EventStore` from scratch reproduces identical
    /// `Projection` portfolio & kill-switch state to incremental live folding.
    #[test]
    fn proptest_replay_is_identical_to_live_projection(
        ops in prop::collection::vec((0_u8..3, 1_i64..=10_000_i64), 1..25),
    ) {
        let dir = TempDir::new("proptest-replay");
        let mut store = EventStore::open(dir.db()).expect("open");
        let mut live = Projection::new(specs()).expect("proj");

        let open = entry(
            0,
            LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash: usd("100000"),
                timezone: "UTC".to_owned(),
            },
        );
        let stored = store.append(&open).expect("append open");
        live.apply(&stored).expect("live open");

        let day0 = entry(
            500,
            LedgerEvent::DayRolled {
                trading_day: Date::constant(2026, 1, 1),
                timezone: "UTC".to_owned(),
                start_of_day_equity: usd("100000"),
            },
        );
        let stored_day = store.append(&day0).expect("append day0");
        live.apply(&stored_day).expect("live day0");

        let mut t = 1_000_i64;
        for (op, amt) in ops {
            t += 1_000;
            let ev = match op {
                0 => LedgerEvent::CashDeposited {
                    book: BookId::Manual,
                    amount: Money::new(Decimal::from(amt), Currency::Usd).unwrap(),
                },
                1 => LedgerEvent::KillSwitchSet {
                    level: Some(KillSwitchLevel::HaltNew),
                    reason: "proptest".to_owned(),
                },
                _ => LedgerEvent::KillSwitchSet {
                    level: None,
                    reason: "clear".to_owned(),
                },
            };
            let stored = store.append(&entry(t, ev)).expect("append");
            live.apply(&stored).expect("live apply");
        }

        let replayed = Projection::replay(specs(), &store).expect("replay");

        prop_assert_eq!(
            live.to_portfolio_state(&account()).unwrap(),
            replayed.to_portfolio_state(&account()).unwrap()
        );
        prop_assert_eq!(
            live.account(&account()).unwrap().kill_switch,
            replayed.account(&account()).unwrap().kill_switch
        );
    }
}
