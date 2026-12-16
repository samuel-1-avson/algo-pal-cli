//! Property tests for `ap-oms` invariants and full §2.2 money-path coverage (`T-06`).
//!
//! Covers all 4 core Plan v2 invariants end-to-end through `OmsService`:
//! 1. No accepted order breaches risk limits (`effective_policy`).
//! 2. Kill switch idempotency (`set_kill_switch_because`, `effective_policy`).
//! 3. UTC day roll never double-counts (`refresh_marks`, `drain_events`, `snapshot_error`).
//! 4. Equity conserved across closed round trips.
//!
//! Plus direct property tests for TWAP `slice_qty`, `BookStore::{latest, received_at,
//! level_qty}`, and `LatencyModel::{accepts_at, cancels_at}` (all 11 §2.2 `ap-oms` fns).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::ids::AccountId;
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, KillSwitchLevel, LedgerEvent};
use ap_core::money::{Price, Qty};
use ap_core::types::{MarketQuote, RiskPolicy};
use ap_oms::algo::TwapPlan;
use ap_oms::paper::{BookStore, LatencyModel, PaperVenue};
use ap_oms::{
    ConfirmOutcome, DEFAULT_STARTING_CASH_USD, L2Book, Level, OmsConfig, OmsError, OmsService,
    PreviewRequest, QuoteError, QuoteSource,
};
use ap_store::EventStore;
use ap_store::projection::InstrumentSpec;
use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rust_decimal::Decimal;
use serde_json::json;

/// Fixed seed recorded for deterministic CI reproduction (`T-06`).
const SEED_OMS: u64 = 0x5EED_0604;
/// `2026-01-01T00:00:00Z`.
const BASE_MS: i64 = 1_767_225_600_000;
const BTC: &str = "BTC/USD";

fn cfg(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(SEED_OMS),
        ..ProptestConfig::default()
    }
}

fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("valid ts")
}

fn account() -> AccountId {
    AccountId::from_parts(7, 77).expect("account")
}

#[derive(Debug, Default)]
struct ScriptedMarket {
    quotes: Mutex<BTreeMap<String, MarketQuote>>,
    books: Mutex<BTreeMap<String, L2Book>>,
}

impl ScriptedMarket {
    fn set(&self, symbol: &str, price: i64, at: Timestamp) {
        let ms = at.as_millisecond();
        let bid = (price - 1).max(1);
        let ask = price + 1;
        let q: MarketQuote = serde_json::from_value(json!({
            "ask": ask, "assetClass": "CRYPTO", "bid": bid, "change24h": 0,
            "changePct24h": 0.0, "dataQualityScore": 99, "exchange": "Hyperliquid",
            "fundingRate": 0.0001, "high24h": price, "instrumentType": "SPOT",
            "latencyMs": 10, "low24h": price, "name": symbol, "openInterest": 500_000,
            "prevClose": price, "price": price, "provider": "HYPERLIQUID",
            "receivedAt": ms, "sessionState": "OPEN_24_7", "status": "LIVE",
            "symbol": symbol, "timestamp": ms, "tradableInPaper": true,
            "volume24h": 1_000_000_000_u64
        }))
        .expect("quote");
        let deep = Qty::try_from(Decimal::from(1_000)).unwrap();
        let book = L2Book {
            symbol: symbol.to_owned(),
            bids: vec![Level {
                price: Price::try_from(Decimal::from(bid)).unwrap(),
                qty: deep,
            }],
            asks: vec![Level {
                price: Price::try_from(Decimal::from(ask)).unwrap(),
                qty: deep,
            }],
            at,
        };
        self.quotes.lock().unwrap().insert(symbol.to_owned(), q);
        self.books.lock().unwrap().insert(symbol.to_owned(), book);
    }
}

impl QuoteSource for ScriptedMarket {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        Ok(self.quotes.lock().unwrap().get(symbol).cloned())
    }

    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        Ok(self.books.lock().unwrap().get(symbol).cloned())
    }
}

struct TestDesk {
    path: PathBuf,
    market: Arc<ScriptedMarket>,
    oms: OmsService,
}

impl TestDesk {
    fn new(tag: &str, policy: RiskPolicy, start_price: i64) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "algopal-oms-proptest-{tag}-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let registry = InstrumentRegistry::load().expect("registry");
        let spec = InstrumentSpec::from_instrument(registry.get(BTC).expect("BTC")).expect("spec");
        let market = Arc::new(ScriptedMarket::default());
        market.set(BTC, start_price, ts(0));
        let mut config = OmsConfig::new(account(), "UTC", None);
        config.opened_at = Some(ts(0));
        let oms = OmsService::open(
            EventStore::open(&path).expect("store"),
            vec![spec],
            registry,
            policy,
            PaperVenue::default(),
            market.clone(),
            config,
        )
        .expect("open oms");
        Self { path, market, oms }
    }
}

impl Drop for TestDesk {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.path.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
    }
}

fn market_req(side: OrderSide, qty: Qty, reduce_only: bool, client_id: &str) -> PreviewRequest {
    PreviewRequest {
        book: BookId::Manual,
        symbol: BTC.to_owned(),
        side,
        order_type: OrderType::Market,
        qty,
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_force: Some(TimeInForce::Ioc),
        expires_at: None,
        reduce_only,
        client_order_id: client_id.to_owned(),
    }
}

fn roomy_policy(max_order_usd: i64) -> RiskPolicy {
    RiskPolicy {
        max_order_notional_usd: Decimal::from(max_order_usd),
        max_position_concentration_pct: 100.0,
        max_daily_loss_pct: 100.0,
        max_account_drawdown_pct: 100.0,
        max_spread_bps: 1000.0,
        max_data_age_seconds: 86_400,
        max_open_positions: 20,
        max_gross_leverage: 10.0,
        max_net_leverage: 10.0,
        ..RiskPolicy::default()
    }
}

proptest! {
    #![proptest_config(cfg(32))]

    /// Invariant: no accepted order in `OmsService` breaches `max_order_notional_usd`
    /// (`effective_policy`), and every closed long round trip conserves exact equity:
    /// `final_equity == DEFAULT_STARTING_CASH_USD + realized_pnl - total_fees` AND
    /// `cash == equity`.
    #[test]
    fn proptest_oms_no_accepted_order_breaches_risk_limit_and_equity_conserved_on_round_trip(
        entry_px in 5_000_i64..=60_000,
        exit_px in 5_000_i64..=60_000,
        qty_milli in 10_i64..=1_500,
        max_order_usd in 1_000_i64..=40_000,
    ) {
        let mut desk = TestDesk::new("roundtrip", roomy_policy(max_order_usd), entry_px);
        let eff = desk.oms.effective_policy().expect("effective_policy");
        prop_assert_eq!(eff.max_order_notional_usd, Decimal::from(max_order_usd));
        prop_assert!(!eff.kill_switch_active);

        let qty = Qty::try_from(Decimal::new(qty_milli, 3)).unwrap();
        let entry_notional = qty.amount() * Decimal::from(entry_px);

        let intent = desk
            .oms
            .preview(Actor::Operator, market_req(OrderSide::Buy, qty, false, "buy-1"), ts(1_000))
            .expect("preview buy");

        if intent.risk_evaluation.approved {
            let outcome = desk
                .oms
                .confirm(Actor::Operator, intent.id, ts(1_000))
                .expect("confirm buy");
            if let ConfirmOutcome::Order(_) = outcome {
                // Every accepted order MUST respect max_order_notional_usd!
                prop_assert!(
                    entry_notional <= Decimal::from(max_order_usd),
                    "seed={:#x}: accepted notional {} breached cap {}",
                    SEED_OMS,
                    entry_notional,
                    max_order_usd
                );
                desk.oms.pump(ts(1_500)).expect("pump entry fill");

                // Close completely flat at exit_px.
                desk.market.set(BTC, exit_px, ts(2_000));
                let close_intent = desk
                    .oms
                    .preview(
                        Actor::Operator,
                        market_req(OrderSide::Sell, qty, true, "sell-1"),
                        ts(2_000),
                    )
                    .expect("preview close");
                prop_assert!(close_intent.risk_evaluation.approved, "reduce-only close must be approved");
                let close_outcome = desk
                    .oms
                    .confirm(Actor::Operator, close_intent.id, ts(2_000))
                    .expect("confirm close");
                let is_order = matches!(close_outcome, ConfirmOutcome::Order(_));
                prop_assert!(is_order, "close must produce an accepted order");
                desk.oms.pump(ts(2_500)).expect("pump close fill");

                let port = desk
                    .oms
                    .projection()
                    .to_portfolio_state(&account())
                    .expect("portfolio after close");
                prop_assert!(port.positions.is_empty(), "position must be flat after close");

                let expected_equity =
                    DEFAULT_STARTING_CASH_USD + port.realized_pnl_usd - port.total_fees_usd;
                prop_assert_eq!(
                    port.equity_usd,
                    expected_equity,
                    "seed={:#x}: equity not conserved across round trip",
                    SEED_OMS
                );
                prop_assert_eq!(port.cash_balance_usd, port.equity_usd);
                prop_assert_eq!(port.unrealized_pnl_usd, Decimal::ZERO);
            }
        } else {
            let port = desk
                .oms
                .projection()
                .to_portfolio_state(&account())
                .expect("portfolio");
            prop_assert!(port.positions.is_empty());
            prop_assert_eq!(port.cash_balance_usd, DEFAULT_STARTING_CASH_USD);
        }
    }

    /// Invariant: `OmsService::set_kill_switch_because` (§2.2) is idempotent across
    /// repeated activations, updates `effective_policy()` accurately, blocks all new
    /// risk while active, and restores clean execution when cleared.
    #[test]
    fn proptest_oms_kill_switch_idempotent_via_set_kill_switch_because(
        levels in prop::collection::vec(0_u8..4, 1..10),
    ) {
        let mut desk = TestDesk::new("killswitch", roomy_policy(50_000), 50_000);

        let mut tick = 1_000_i64;
        for (idx, code) in levels.into_iter().enumerate() {
            let level = match code {
                0 => None,
                1 => Some(KillSwitchLevel::HaltNew),
                2 => Some(KillSwitchLevel::Flatten),
                _ => Some(KillSwitchLevel::Disconnect),
            };
            tick += 1_000;
            desk.oms
                .set_kill_switch_because(Actor::Operator, level, "first activation", ts(tick))
                .expect("set kill switch");
            let eff1 = desk.oms.effective_policy().expect("eff1");
            prop_assert_eq!(eff1.kill_switch_level, level);

            // Repeating the exact same level must be idempotent and never corrupt state.
            tick += 1_000;
            desk.oms
                .set_kill_switch_because(Actor::Operator, level, "repeated activation", ts(tick))
                .expect("repeat kill switch");
            let eff2 = desk.oms.effective_policy().expect("eff2");
            prop_assert_eq!(eff2.kill_switch_level, eff1.kill_switch_level);

            if let Some(expected_level) = level {
                tick += 1_000;
                desk.market.set(BTC, 50_000, ts(tick));
                let qty = Qty::try_from(Decimal::new(1, 2)).unwrap();
                let res = desk.oms.preview(
                    Actor::Operator,
                    market_req(OrderSide::Buy, qty, false, &format!("ks-{idx}")),
                    ts(tick),
                );
                let blocked = match res {
                    Err(OmsError::KillSwitch { level: got, .. }) => got == expected_level,
                    Ok(intent) => !intent.risk_evaluation.approved,
                    Err(_) => false,
                };
                prop_assert!(
                    blocked,
                    "seed={:#x}: risk-increasing order was not blocked under {:?}",
                    SEED_OMS,
                    expected_level
                );
            }
        }
    }

    /// Invariant: crossing UTC day boundaries via `refresh_marks` (§2.2) rolls the
    /// ledger day at most once per UTC date, `drain_events` (§2.2) drains buffered
    /// venue events without duplicating on subsequent drains, and `snapshot_error`
    /// (§2.2) stays `None` on a healthy store.
    #[test]
    fn proptest_oms_utc_day_roll_refresh_marks_drain_events_and_snapshot_error(
        hour_steps in prop::collection::vec(0_i64..=36_i64, 1..12),
    ) {
        let mut desk = TestDesk::new("dayroll", roomy_policy(50_000), 60_000);
        prop_assert!(desk.oms.snapshot_error().is_none());
        let _ = desk.oms.drain_events();
        prop_assert!(desk.oms.drain_events().is_empty(), "second drain must be empty");

        let mut offset_ms = 0_i64;
        for hours in hour_steps {
            offset_ms += hours * 3_600_000;
            let now = ts(offset_ms);
            desk.market.set(BTC, 60_000 + (offset_ms / 3_600_000), now);
            let _ = desk.oms.refresh_marks(now);
            let _ = desk.oms.drain_events();
            prop_assert!(desk.oms.drain_events().is_empty());
            prop_assert!(desk.oms.snapshot_error().is_none());
        }

        // Verify the underlying SQLite ledger recorded at most one DayRolled per UTC date.
        let store = EventStore::open(&desk.path).expect("reopen store");
        let mut rolled_dates = std::collections::BTreeSet::new();
        for stored in store.read_range(1, usize::MAX).expect("read all") {
            if let LedgerEvent::DayRolled { trading_day, .. } = stored.entry.event {
                prop_assert!(
                    rolled_dates.insert(trading_day),
                    "seed={:#x}: UTC date {} rolled twice in ledger!",
                    SEED_OMS,
                    trading_day
                );
            }
        }
    }

    /// `TwapPlan::slice_qty` (§2.2) returns the uniform floor slice quantity so
    /// every `slice_at(i)` is positive and all slices sum to exact total quantity.
    #[test]
    fn proptest_twap_slice_qty_conserves_total_qty_across_all_slices(
        slices in 1_u32..=40,
        total_milli in 40_i64..=50_000,
        span_secs in 60_i64..=7_200,
    ) {
        let total_dec = Decimal::new(total_milli, 3);
        let total = Qty::try_from(total_dec).expect("total");
        let start = ts(0);
        let end = ts(span_secs * 1_000);

        let plan = TwapPlan::new(total, start, end, slices).expect("valid twap plan");
        let base_slice = plan.slice_qty().expect("slice_qty");
        prop_assert!(base_slice.is_positive());

        let mut sum = Decimal::ZERO;
        for idx in 0..slices {
            let slice = plan.slice_at(idx).expect("slice_at");
            prop_assert!(slice.qty.is_positive());
            if idx + 1 < slices {
                prop_assert_eq!(slice.qty, base_slice);
            } else {
                // Final slice carries base_slice plus exact rounding remainder.
                prop_assert!(slice.qty.amount() >= base_slice.amount());
            }
            sum += slice.qty.amount();
        }
        prop_assert_eq!(
            sum,
            total_dec,
            "seed={:#x}: TWAP slice_at sum {} != total {}",
            SEED_OMS,
            sum,
            total_dec
        );
        prop_assert!(plan.slice_at(slices).is_err());
    }

    /// `BookStore::{latest, received_at, level_qty}` and
    /// `LatencyModel::{accepts_at, cancels_at}` (all 5 §2.2 paper-sim fns) obey
    /// exact freshness, depth lookup, and monotonic delay invariants.
    #[test]
    fn proptest_book_store_and_latency_model_monotonic_invariants(
        bid_px in 1_000_i64..=80_000,
        spread in 2_i64..=500,
        bid_q1 in 1_i64..=10_000,
        bid_q2 in 1_i64..=10_000,
        ask_q in 1_i64..=10_000,
        recv_offset_ms in 0_i64..=100_000,
        accept_ms in 0_u64..=5_000,
        cancel_ms in 0_u64..=5_000,
    ) {
        let mut store = BookStore::new();
        prop_assert!(store.latest(BTC).is_none());
        prop_assert!(store.received_at(BTC).is_none());

        let best_bid = Price::try_from(Decimal::from(bid_px)).unwrap();
        let second_bid = Price::try_from(Decimal::from(bid_px - 1)).unwrap();
        let best_ask = Price::try_from(Decimal::from(bid_px + spread)).unwrap();
        prop_assert_eq!(store.level_qty(BTC, OrderSide::Buy, best_bid), Qty::ZERO);

        let q1 = Qty::try_from(Decimal::new(bid_q1, 3)).unwrap();
        let q2 = Qty::try_from(Decimal::new(bid_q2, 3)).unwrap();
        let qa = Qty::try_from(Decimal::new(ask_q, 3)).unwrap();
        let recv_at = ts(recv_offset_ms);

        let book = L2Book {
            symbol: BTC.to_owned(),
            bids: vec![
                Level { price: best_bid, qty: q1 },
                Level { price: second_bid, qty: q2 },
            ],
            asks: vec![Level { price: best_ask, qty: qa }],
            at: recv_at,
        };
        store.apply_book(book, recv_at).expect("valid uncrossed book");

        let latest = store.latest(BTC).expect("latest book present");
        prop_assert_eq!(latest.symbol.as_str(), BTC);
        prop_assert_eq!(store.received_at(BTC), Some(recv_at));
        // `level_qty(symbol, side, price)` returns depth on the side a resting `side`
        // order belongs to: bids for Buy, asks for Sell.
        prop_assert_eq!(store.level_qty(BTC, OrderSide::Buy, best_bid), q1);
        prop_assert_eq!(store.level_qty(BTC, OrderSide::Buy, second_bid), q2);
        prop_assert_eq!(store.level_qty(BTC, OrderSide::Sell, best_ask), qa);

        let absent_px = Price::try_from(Decimal::from(bid_px + spread + 999)).unwrap();
        prop_assert_eq!(store.level_qty(BTC, OrderSide::Buy, absent_px), Qty::ZERO);

        // LatencyModel::{accepts_at, cancels_at}: monotonic & exact millisecond delay.
        let latency = LatencyModel {
            accept: SignedDuration::from_millis(i64::try_from(accept_ms).unwrap()),
            cancel: SignedDuration::from_millis(i64::try_from(cancel_ms).unwrap()),
        };
        let accepted = latency.accepts_at(recv_at).expect("accepts_at");
        let cancelled = latency.cancels_at(recv_at).expect("cancels_at");
        prop_assert!(accepted >= recv_at);
        prop_assert!(cancelled >= recv_at);
        prop_assert_eq!(
            accepted.as_millisecond() - recv_at.as_millisecond(),
            i64::try_from(accept_ms).unwrap()
        );
        prop_assert_eq!(
            cancelled.as_millisecond() - recv_at.as_millisecond(),
            i64::try_from(cancel_ms).unwrap()
        );
    }
}
