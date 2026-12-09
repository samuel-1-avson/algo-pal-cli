//! The OMS service: the single writer to the ledger (P5-T13, D-049).
//!
//! [`OmsService`] owns the one writing [`EventStore`], the live
//! [`Projection`], the [`PaperVenue`], the instrument registry, the effective
//! [`RiskPolicy`] and the client-order-id index. Every mutation of trading state
//! goes through one private door (`commit`): the event is wrapped
//! in a [`LedgerEntry`] that carries the caller's [`Actor`], the account, the
//! current epoch and the intent or order the event belongs to, its `at` is
//! truncated to whole milliseconds (B-49 (h)), and the projection **dry-runs**
//! the event on a clone before anything is appended (D-049 (1), B-49 (a)). A
//! rejected dry run is an error and writes nothing, so a bug cannot poison the
//! log with an event that would stop every later replay at that `seq`.
//!
//! # The only trade path
//!
//! ```text
//! preview  -> INTENT_CREATED (risk evaluated, may be INTENT_REJECTED)
//! confirm  -> TTL check -> fresh quote and book -> rebuilt portfolio
//!          -> risk re-check -> INTENT_CONFIRMED -> venue submit -> ORDER_SUBMITTED
//! pump     -> ORDER_ACCEPTED / ORDER_FILLED + FEE_CHARGED / ORDER_CANCELED / ORDER_EXPIRED
//! ```
//!
//! `confirm` never reuses the preview's quote or risk evaluation: a price that
//! moved past the policy between the two calls blocks the order and appends
//! `INTENT_REJECTED` with the reasons. Re-confirming a confirmed intent returns
//! the existing order and appends nothing.
//!
//! # Lazy day roll
//!
//! Before any risk read the service checks the projection's trading day. A fresh
//! epoch (or a new local date in the account's zone) appends `DAY_ROLLED` with
//! the equity at that exact instant, because the projection refuses to build a
//! [`PortfolioState`] without one and would otherwise fail every order on a new
//! day (B-49 (b)). A date that goes backwards never rolls: re-arming a tripped
//! daily-loss breaker is worse than a stale baseline.
//!
//! # Reduce-only survives an undefined portfolio
//!
//! When equity, peak equity or start-of-day equity is not positive the
//! projection cannot compute its display ratios, so [`Projection::to_portfolio_state`]
//! fails. A reduce-only order that strictly reduces an existing position still
//! has to reach the market: the service evaluates it with zeros for those
//! undefined ratios, where the evaluator's risk-reducing exemption removes the
//! exposure rules, and refuses every other order (D-049 (4), B-49 (c)).
//!
//! # Actors and books
//!
//! Every method takes an [`Actor`] and a [`BookId`]. `Actor::Bot(x)` may act
//! only on `BookId::Bot(x)`; `Operator` and `System` act anywhere.
//! Account-level events (`KILL_SWITCH_SET`, `DAY_ROLLED`, `MARK_UPDATED`, a
//! policy or budget change) are operator/system only, refused here as well as
//! by the projection (audit M3, defence in depth).
//!
//! # No replace
//!
//! The ledger has no `REPLACED` event (D-049 (8), B-50 (d)), so the service
//! exposes [`OmsService::cancel`] plus a fresh preview/confirm instead of a
//! replacement.

pub mod error;
pub mod quote;
mod rehydrate;

pub use self::rehydrate::{Rehydrated, SkippedOrder};

use std::collections::BTreeMap;
use std::sync::Arc;

use ap_core::enums::{
    Actor, InstrumentType, IntentStatus, OperationalMode, OrderSide, OrderStatus, OrderType,
    TimeInForce,
};
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{BookId, BudgetSubject, Epoch, KillSwitchLevel, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, MAX_PRICE_SCALE, Money, Price, Qty};
use ap_core::types::{
    Fill, Instrument, MarketQuote, Order, OrderIntent, PortfolioState, Position, RiskEvaluation,
    RiskPolicy,
};
use ap_core::{AccountId, BotId, CorrelationId, FillId, IntentId, OrderId};
use ap_risk::budget::{BudgetContext, BudgetUsage};
use ap_risk::day_roll::trading_day;
use ap_risk::{
    EvalContext, PreTradeRequest, RequestedMode, evaluate_corrected, evaluate_corrected_with_budget,
};
use ap_store::projection::{AccountState, IntentPhase, IntentState, OrderPhase, ProjectionError};
use ap_store::{EventStore, InstrumentSpec, Projection, RestorePath};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::borrow::{BorrowModel, borrow};
use crate::error::TransitionError;
use crate::funding::{FundingModel, funding};
use crate::intent::{
    ClientOrderIds, IntentFingerprint, IntentInput, IntentInputKind, IntentLifecycle,
    IntentOutcome, Registration, intent_transition,
};
use crate::paper::PaperVenue;
use crate::venue::{
    ExecutionVenue, FillDraft, L2Book, SubmitRequest, TradePrint, TrailingStop, VenueError,
    VenueEvent,
};

use self::error::OmsError;
use self::quote::{BlackoutSource, NoCalendar, QuoteSource};

/// The paper account's starting cash, in USD.
///
/// The reference creates its paper account with `$100,000` (`lib/engine/store.ts`,
/// `INITIAL_CAPITAL_USD`). The OMS configuration carries no amount, so a new
/// account opens with this constant; a different balance is a deposit, not an
/// opening.
pub const DEFAULT_STARTING_CASH_USD: Decimal = Decimal::from_parts(100_000, 0, 0, false, 0);

/// How the service is wired to one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmsConfig {
    /// The account whose ledger this service writes.
    pub account: AccountId,
    /// IANA time zone of the trading-day boundary, for example `UTC`.
    ///
    /// Used when the account is opened. A reopened log keeps the zone recorded
    /// in its `ACCOUNT_OPENED` entry.
    pub timezone: String,
    /// Write a snapshot whenever the projection's `last_seq` is a multiple of
    /// this cadence, or `None` to never snapshot.
    pub snapshot_every: Option<u64>,
    /// The instant `ACCOUNT_OPENED` is stamped with, or `None` for the wall
    /// clock. A fixed instant makes an opening replayable (B-55 (b)).
    pub opened_at: Option<Timestamp>,
}

impl OmsConfig {
    /// Builds a configuration for `account`.
    #[must_use]
    pub fn new(
        account: AccountId,
        timezone: impl Into<String>,
        snapshot_every: Option<u64>,
    ) -> Self {
        Self {
            account,
            timezone: timezone.into(),
            snapshot_every,
            opened_at: None,
        }
    }

    /// Stamps `ACCOUNT_OPENED` with `at` instead of the wall clock.
    #[must_use]
    pub fn opened_at(mut self, at: Timestamp) -> Self {
        self.opened_at = Some(at);
        self
    }
}

/// One request to preview an order.
///
/// Prices and quantities are exact. `time_force` is optional because an
/// [`OrderIntent`] stores an optional time in force; `None` means `GTC` for the
/// venue. `expires_at` belongs to a `GTD` order only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRequest {
    /// Book the order trades for.
    pub book: BookId,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction.
    pub side: OrderSide,
    /// Execution instruction.
    pub order_type: OrderType,
    /// Requested quantity, strictly positive.
    pub qty: Qty,
    /// Limit price for a limit or stop-limit order.
    pub limit_price: Option<Price>,
    /// Trigger price of a stop or stop-limit order.
    pub stop_price: Option<Price>,
    /// Trailing distance of a trailing stop (a `StopLoss` with no
    /// `stop_price`).
    pub trailing: Option<TrailingStop>,
    /// Time in force; `None` means `GTC` at the venue.
    pub time_force: Option<TimeInForce>,
    /// Expiry of a `GTD` order; forbidden for every other time in force.
    pub expires_at: Option<Timestamp>,
    /// Whether the order may only reduce existing exposure.
    pub reduce_only: bool,
    /// Client-supplied idempotency key, unique within the epoch.
    pub client_order_id: String,
}

/// What [`OmsService::confirm`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfirmOutcome {
    /// The order was submitted to the venue for the first time.
    Order(OrderId),
    /// The intent was already confirmed for this order; nothing was appended.
    AlreadyConfirmed(OrderId),
    /// The fresh risk re-check blocked the order; `INTENT_REJECTED` was
    /// appended and no order exists.
    Rejected {
        /// One entry per failed rule, in evaluation order.
        reasons: Vec<String>,
    },
}

/// The single writer of the trading ledger: intent, risk, orders and events.
///
/// Construct it with [`OmsService::open`], trade through
/// [`preview`](Self::preview) and [`confirm`](Self::confirm), advance the venue
/// with [`pump`](Self::pump) or [`tick`](Self::tick), and read state through
/// [`projection`](Self::projection) and [`store`](Self::store).
#[derive(Debug)]
pub struct OmsService {
    /// The one writing event store.
    store: EventStore,
    /// The live fold of that store.
    projection: Projection,
    /// Instrument metadata for validation and funding eligibility.
    instruments: InstrumentRegistry,
    /// The policy used when the ledger holds none.
    policy: RiskPolicy,
    /// The paper venue the service drives.
    venue: PaperVenue,
    /// Prices and books.
    quotes: Arc<dyn QuoteSource>,
    /// The economic calendar, clear by default.
    blackout: Arc<dyn BlackoutSource>,
    /// Account wiring.
    config: OmsConfig,
    /// Per-epoch client-order-id index.
    client_order_ids: ClientOrderIds,
    /// The payload of every intent of the current epoch, by id.
    intents: BTreeMap<IntentId, OrderIntent>,
    /// The payload of every order of the current epoch, by id.
    orders: BTreeMap<OrderId, Order>,
    /// The working flatten order of each `(book, symbol)`: a close submitted by
    /// [`flatten`](Self::flatten) that has not reached a terminal phase (B-53).
    /// In memory only; a restart forgets it, as it forgets the paper venue.
    flattening: BTreeMap<(BookId, String), OrderId>,
    /// Last settled funding boundary per `(book, symbol)`.
    ///
    /// It never comes from a position's `updated_at`: a fill must not move the
    /// anchor. Opening rebuilds it from the log's `FUNDING_ACCRUED` entries;
    /// their `at` is the settle instant, which [`accrue_one`](Self::accrue_one)
    /// reduces to its boundary index. The interval itself is not persisted, so
    /// a restart under a changed interval re-anchors on the new grid.
    last_funding: BTreeMap<(BookId, String), Timestamp>,
    /// Last settled borrow boundary per `(book, symbol)`; same shape and same
    /// restart rule as the funding checkpoint.
    last_borrow: BTreeMap<(BookId, String), Timestamp>,
    /// The perpetual funding schedule.
    funding_model: FundingModel,
    /// The short-borrow schedule.
    borrow_model: BorrowModel,
    /// How the projection was restored.
    restore_path: RestorePath,
    /// Counter for the random half of every new identifier.
    next_id: u128,
    /// Venue events already mapped to ledger entries, for
    /// [`drain_events`](Self::drain_events).
    buffered: Vec<VenueEvent>,
    /// What [`open`](Self::open) re-registered with the venue (REM-T04a).
    rehydrated: Rehydrated,
}

impl OmsService {
    /// Opens the store, restores the projection and writes `ACCOUNT_OPENED`
    /// when the log is empty.
    ///
    /// A fresh store restores as [`RestorePath::Replay`] with zero events; a
    /// store with a valid snapshot restores through it. The account is opened
    /// with [`DEFAULT_STARTING_CASH_USD`], the account currency USD and the
    /// configured time zone, and never re-opened afterwards.
    ///
    /// Opening does not verify the hash chain. A restore through a snapshot
    /// trusts the snapshot body once it is bound to the chain head, and reads
    /// only the tail after it, so tamper detection is an explicit step: run
    /// `algopal audit verify` after an unclean stop, and before a restored
    /// account is trusted (B-58 (e)).
    ///
    /// # Rehydration
    ///
    /// The paper venue is in memory, so after a restart it has never seen the
    /// orders the restored projection still calls live. Opening therefore
    /// re-submits every such order to the venue, stamped with its original
    /// `created_at` so the accept action is already due, and records the
    /// outcome in [`rehydrated`](Self::rehydrated). The step writes no ledger
    /// events — the log already records these orders — and a venue refusal
    /// never fails the open; it is reported in the summary instead (REM-T04a).
    ///
    /// # Errors
    ///
    /// - [`OmsError::Ledger`] when a stored event, or the opening event, is
    ///   rejected by the projection, including an invalid instrument spec;
    /// - [`OmsError::Store`] when the store cannot be read or written;
    /// - [`OmsError::AccountNotOpen`] when the log is not empty but has no
    ///   account with the configured id;
    /// - [`OmsError::InvalidOrder`] when `snapshot_every` is zero or the
    ///   policy fails [`RiskPolicy::validate`];
    /// - [`OmsError::Transition`] when the stored client-order-id index
    ///   conflicts;
    /// - [`OmsError::Overflow`] when a counter or an instant is out of range.
    pub fn open(
        store: EventStore,
        specs: Vec<InstrumentSpec>,
        instruments: InstrumentRegistry,
        policy: RiskPolicy,
        venue: PaperVenue,
        quotes: Arc<dyn QuoteSource>,
        config: OmsConfig,
    ) -> Result<Self, OmsError> {
        if config.snapshot_every == Some(0) {
            return Err(OmsError::InvalidOrder {
                reason: "the snapshot cadence must be positive".to_owned(),
            });
        }
        // A policy with an unenforceable limit would disable that breaker
        // silently, so the service refuses to open with one (B-27, reviewer).
        policy.validate().map_err(|error| OmsError::InvalidOrder {
            reason: format!("the risk policy is not valid: {error}"),
        })?;
        let restored = store.restore(specs)?;
        let mut service = Self {
            store,
            projection: restored.projection,
            instruments,
            policy,
            venue,
            quotes,
            blackout: Arc::new(NoCalendar),
            config,
            client_order_ids: ClientOrderIds::default(),
            intents: BTreeMap::new(),
            orders: BTreeMap::new(),
            flattening: BTreeMap::new(),
            last_funding: BTreeMap::new(),
            last_borrow: BTreeMap::new(),
            funding_model: FundingModel {
                interval: SignedDuration::from_hours(8),
                rate_bps: 0,
            },
            borrow_model: BorrowModel {
                interval: SignedDuration::from_hours(8),
                rate_bps: 0,
            },
            restore_path: restored.path,
            next_id: 1,
            buffered: Vec::new(),
            rehydrated: Rehydrated::default(),
        };
        if service.projection.last_seq() == 0 {
            let at = truncate(service.config.opened_at.unwrap_or_else(Timestamp::now));
            let starting_cash =
                Money::new(DEFAULT_STARTING_CASH_USD, Currency::Usd).map_err(|_| {
                    OmsError::Overflow {
                        what: "starting cash",
                    }
                })?;
            let entry = service.prepare_opening(starting_cash, at);
            service.commit(&entry)?;
        }
        let account = service.projection.account(&service.config.account).ok_or(
            OmsError::AccountNotOpen {
                account: service.config.account,
            },
        )?;
        let epoch = account.epoch;
        service.rebuild_indexes(epoch)?;
        service.next_id = u128::from(service.projection.last_seq())
            .checked_add(1)
            .ok_or(OmsError::Overflow {
                what: "identifier counter",
            })?;
        service.rehydrated = service.rehydrate()?;
        Ok(service)
    }

    /// The live projection (read only).
    #[must_use]
    pub const fn projection(&self) -> &Projection {
        &self.projection
    }

    /// The account this service writes.
    #[must_use]
    pub const fn account(&self) -> &AccountId {
        &self.config.account
    }

    /// The event store (read only; every write is longer than `&self`).
    #[must_use]
    pub const fn store(&self) -> &EventStore {
        &self.store
    }

    /// How [`open`](Self::open) built the projection.
    #[must_use]
    pub const fn restore_path(&self) -> RestorePath {
        self.restore_path
    }

    /// What [`open`](Self::open) re-registered with the venue (REM-T04a).
    ///
    /// The paper venue is in memory, so a restarted service cannot rely on it
    /// to still hold the orders the log calls live. Opening submits each of
    /// them to the venue again and records the outcome here. A skipped order
    /// stays exactly as the log recorded it: rehydration writes no ledger
    /// events, and a venue refusal never fails the open.
    #[must_use]
    pub const fn rehydrated(&self) -> &Rehydrated {
        &self.rehydrated
    }

    /// Takes the venue events mapped to ledger entries since the last call.
    ///
    /// [`pump`](Self::pump) also returns the events it mapped; a caller that
    /// uses `pump` needs this only for an observer that runs on a different
    /// path.
    #[must_use]
    pub fn drain_events(&mut self) -> Vec<VenueEvent> {
        std::mem::take(&mut self.buffered)
    }

    /// Replaces the economic-calendar source. The default is [`NoCalendar`],
    /// which refuses while the policy's blackout window is on.
    pub fn set_blackout_source(&mut self, source: Arc<dyn BlackoutSource>) {
        self.blackout = source;
    }

    /// Replaces the perpetual funding schedule. The default charges a zero
    /// rate over eight hours.
    pub fn set_funding_model(&mut self, model: FundingModel) {
        self.funding_model = model;
    }

    /// The perpetual funding schedule in force.
    #[must_use]
    pub const fn funding_model(&self) -> &FundingModel {
        &self.funding_model
    }

    /// Replaces the short-borrow schedule. The default charges a zero rate over
    /// eight hours.
    pub fn set_borrow_model(&mut self, model: BorrowModel) {
        self.borrow_model = model;
    }

    /// The short-borrow schedule in force.
    #[must_use]
    pub const fn borrow_model(&self) -> &BorrowModel {
        &self.borrow_model
    }

    /// Records one mark price for valuation.
    ///
    /// The venue cannot be a book of record (D-041 (2)), so the engine feeds
    /// observed marks here; the projection values positions at the latest mark.
    /// A mark is account-level and therefore operator/system only.
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for a bot, agent, MCP client or plugin;
    /// [`OmsError::UnknownInstrument`] when `symbol` is not in the projection;
    /// [`OmsError::InvalidOrder`] for a non-positive price;
    /// [`OmsError::Ledger`] when the ledger refuses the mark (for example one
    /// that goes back in time); and the append errors of
    /// the append errors of the private writer.
    pub fn update_mark(
        &mut self,
        actor: Actor,
        symbol: &str,
        price: Price,
        observed_at: Timestamp,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                BookId::Manual,
                "record a mark",
                "marks are account-level and operator/system only",
            ));
        }
        if !self.projection.specs().contains_key(symbol) {
            return Err(OmsError::UnknownInstrument {
                symbol: symbol.to_owned(),
            });
        }
        if !price.is_positive() {
            return Err(OmsError::InvalidOrder {
                reason: format!("a mark price must be positive, got {price}"),
            });
        }
        self.append(
            actor,
            BookId::Manual,
            LedgerEvent::MarkUpdated {
                symbol: symbol.to_owned(),
                mark: price,
                observed_at: truncate(observed_at),
            },
            now,
        )?;
        Ok(())
    }

    /// Validates and risk-evaluates an order, and records the intent.
    ///
    /// The intent gets fresh [`IntentId`] and [`OrderId`] values and a
    /// confirmation TTL of exactly 120 s. A blocked evaluation still records
    /// the intent and appends `INTENT_REJECTED`; the returned intent carries
    /// the evaluation either way. An identical `client_order_id` returns the
    /// original intent and appends nothing; a different fingerprint for the
    /// same id is a conflict.
    ///
    /// # Errors
    ///
    /// - [`OmsError::ActorNotAllowed`] when a bot names another book;
    /// - [`OmsError::KillSwitch`] when the effective level refuses the order;
    /// - [`OmsError::UnknownInstrument`], [`OmsError::InvalidOrder`] or
    ///   [`OmsError::Transition`] for a malformed request;
    /// - [`OmsError::NoQuote`], [`OmsError::Quote`] or [`OmsError::Blackout`]
    ///   when market data is unusable;
    /// - [`OmsError::Ledger`] when the dry run rejects a recorded event;
    /// - [`OmsError::Store`] when the append fails.
    #[allow(clippy::too_many_lines, clippy::needless_pass_by_value)]
    pub fn preview(
        &mut self,
        actor: Actor,
        request: PreviewRequest,
        now: Timestamp,
    ) -> Result<OrderIntent, OmsError> {
        let now = truncate(now);
        check_actor_book(actor, request.book, "preview")?;
        if request.client_order_id.trim().is_empty() {
            return Err(OmsError::from(TransitionError::EmptyClientOrderId));
        }
        let instrument = self.validated_instrument(&request, now)?;
        // Idempotency comes before any market read: a repeated preview of an
        // identical request returns the original intent even when the account
        // has since become unvaluable or a kill switch was raised.
        let fingerprint = fingerprint_of(&request);
        if let Some((existing, existing_id)) =
            self.client_order_ids.lookup(&request.client_order_id)
        {
            if *existing == fingerprint {
                return self
                    .intents
                    .get(&existing_id)
                    .cloned()
                    .ok_or(OmsError::UnknownIntent {
                        intent: existing_id,
                    });
            }
            return Err(OmsError::from(TransitionError::ClientOrderIdConflict {
                client_order_id: request.client_order_id.clone(),
                existing: existing_id,
            }));
        }
        let policy = self.effective_policy()?;
        check_kill_switch(&policy, request.reduce_only)?;
        self.ensure_day_rolled(now)?;
        let quote = self.fetch_quote(&request.symbol)?;
        // P0-3: a limit-style order is risked at its worst case, not at the
        // mark, so the caps see the most the order can cost and the recorded
        // intent agrees with the verdict it carries.
        let reference_price = risk_price(
            request.order_type,
            request.limit_price,
            request.side,
            &quote,
        )?;
        let lifecycle = IntentLifecycle::created(now)?;
        let intent_id = self.new_intent_id(now)?;
        // P0-2: "is this reducing?" is answered by the submitting book alone.
        let portfolio = self.portfolio_for_risk(
            request.book,
            &request.symbol,
            request.side,
            request.qty,
            request.reduce_only,
        )?;
        let context = self.eval_context(&policy, now)?;
        let evaluation = self.evaluate_risk(
            &request,
            &instrument,
            &quote,
            &portfolio,
            &policy,
            &context,
            actor,
        )?;
        let status = match (evaluation.approved, needs_approval(actor)) {
            (false, _) => IntentStatus::Rejected,
            (true, true) => IntentStatus::PendingApproval,
            (true, false) => IntentStatus::PendingConfirmation,
        };
        let intent = OrderIntent {
            id: intent_id,
            client_order_id: request.client_order_id.clone(),
            symbol: request.symbol.clone(),
            side: request.side,
            order_type: request.order_type,
            time_in_force: request.time_force,
            qty: request.qty,
            limit_price: request.limit_price,
            stop_price: request.stop_price,
            take_profit_price: None,
            stop_loss_price: None,
            twap_slices: None,
            trailing_distance_bps: request.trailing.map(|trailing| trailing.distance_bps),
            gtd_expires_at: request.expires_at.map(truncate),
            reference_price,
            provider: quote.provider,
            price_timestamp: quote.timestamp,
            reduce_only: request.reduce_only,
            mode: OperationalMode::Paper,
            bot_id: bot_of(request.book),
            status,
            risk_evaluation: evaluation,
            created_at: now,
            expires_at: lifecycle.expires_at,
        };
        // P0-11: the creation and its single outcome event are committed in one
        // store transaction. A crash can then never leave an intent with no
        // terminal or approval event and burn its client order id, and a batch
        // the projection refuses writes nothing at all.
        let created = self.prepare(
            actor,
            request.book,
            LedgerEvent::IntentCreated {
                book: request.book,
                intent: Box::new(intent.clone()),
            },
            None,
            now,
        )?;
        let created_seq = self
            .projection
            .last_seq()
            .checked_add(1)
            .ok_or(OmsError::Overflow { what: "seq" })?;
        let mut batch = vec![created];
        if !intent.risk_evaluation.approved {
            let reason = intent.risk_evaluation.blocked_reasons.join("; ");
            batch.push(self.prepare(
                actor,
                request.book,
                LedgerEvent::IntentRejected { intent_id, reason },
                Some(created_seq),
                now,
            )?);
        } else if intent.status == IntentStatus::PendingApproval {
            // The proposer cannot ask for its own approval; the service records
            // the request, and an operator decides (D-056).
            batch.push(self.prepare(
                Actor::System,
                request.book,
                LedgerEvent::IntentApprovalRequested { intent_id },
                None,
                now,
            )?);
        }
        self.commit_batch(&batch)?;
        // The id is registered only once its intent is durable: a failed batch
        // leaves no intent on disk, so burning the id would refuse a retry that
        // has nothing to collide with.
        if let Registration::Existing(existing_id) =
            self.client_order_ids
                .register(&request.client_order_id, fingerprint, intent_id)?
        {
            // Single writer, so this cannot race: the earlier lookup found no
            // entry. Report it rather than leave two intents claiming one id.
            return Err(OmsError::InvalidOrder {
                reason: format!(
                    "client order id {:?} was registered by {existing_id} during this preview",
                    request.client_order_id
                ),
            });
        }
        self.intents.insert(intent_id, intent.clone());
        Ok(intent)
    }

    /// Approves an intent that an agent, MCP client or plugin proposed, so that it
    /// can be confirmed (D-056). Only the operator or the system approves, and
    /// the approval must fall inside the intent's TTL, as the confirmation does.
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownIntent`]; [`OmsError::ActorNotAllowed`] for any other
    /// actor; [`OmsError::Expired`] when the TTL has elapsed (the intent is
    /// expired and `INTENT_EXPIRED` is appended); [`OmsError::Transition`] when
    /// the intent is not awaiting approval; and the append errors.
    pub fn approve(
        &mut self,
        actor: Actor,
        intent_id: IntentId,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        let book = self.intent_book(intent_id)?;
        check_actor_book(actor, book, "approve")?;
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                "approve",
                "only the operator or the system approves an intent",
            ));
        }
        let lifecycle = self.intent_lifecycle(intent_id)?;
        match intent_transition(&lifecycle, &IntentInput::Approve { now }) {
            Ok(_) => {}
            Err(TransitionError::TtlElapsed { expires_at, .. }) => {
                self.append(actor, book, LedgerEvent::IntentExpired { intent_id }, now)?;
                return Err(OmsError::Expired {
                    intent: intent_id,
                    expires_at,
                });
            }
            Err(source) => return Err(OmsError::from(source)),
        }
        self.append(actor, book, LedgerEvent::IntentApproved { intent_id }, now)?;
        Ok(())
    }

    /// Denies an intent that is awaiting approval: it is rejected with `reason`
    /// and can no longer be approved or confirmed (D-056).
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownIntent`]; [`OmsError::ActorNotAllowed`] for any other
    /// actor; [`OmsError::Transition`] when the intent is not awaiting approval;
    /// and the append errors.
    pub fn deny(
        &mut self,
        actor: Actor,
        intent_id: IntentId,
        reason: impl Into<String>,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        let book = self.intent_book(intent_id)?;
        check_actor_book(actor, book, "deny")?;
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                "deny",
                "only the operator or the system denies an intent",
            ));
        }
        let lifecycle = self.intent_lifecycle(intent_id)?;
        intent_transition(&lifecycle, &IntentInput::Reject)?;
        self.append(
            actor,
            book,
            LedgerEvent::IntentRejected {
                intent_id,
                reason: reason.into(),
            },
            now,
        )?;
        Ok(())
    }

    /// Confirms a pending intent: TTL, fresh market data, fresh risk, submit.
    ///
    /// `now` at or after the intent's `expires_at` appends `INTENT_EXPIRED` and
    /// returns [`OmsError::Expired`]. A repeat confirmation returns
    /// [`ConfirmOutcome::AlreadyConfirmed`] and appends nothing. A blocked
    /// re-check appends `INTENT_REJECTED` and returns
    /// [`ConfirmOutcome::Rejected`] with the reasons.
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownIntent`], [`OmsError::ActorNotAllowed`],
    /// [`OmsError::Transition`], [`OmsError::Expired`], [`OmsError::NoQuote`],
    /// [`OmsError::Quote`], [`OmsError::Blackout`], [`OmsError::MissingMark`],
    /// [`OmsError::Ledger`], [`OmsError::Store`] and [`OmsError::Venue`].
    #[allow(clippy::too_many_lines)]
    pub fn confirm(
        &mut self,
        actor: Actor,
        intent_id: IntentId,
        now: Timestamp,
    ) -> Result<ConfirmOutcome, OmsError> {
        let now = truncate(now);
        let intent = self
            .intents
            .get(&intent_id)
            .cloned()
            .ok_or(OmsError::UnknownIntent { intent: intent_id })?;
        let book = book_of(intent.bot_id);
        check_actor_book(actor, book, "confirm")?;
        let state = self.intent_state(intent_id)?;
        let lifecycle = IntentLifecycle {
            phase: state.phase,
            order_id: state.order_id,
            created_at: state.created_at,
            expires_at: state.expires_at,
        };
        if lifecycle.phase == IntentPhase::Confirmed {
            let order_id = lifecycle.order_id.ok_or(OmsError::InvalidOrder {
                reason: "a confirmed intent has no order id in the projection".to_owned(),
            })?;
            return match intent_transition(&lifecycle, &IntentInput::Confirm { order_id, now })? {
                IntentOutcome::AlreadyConfirmed(order_id) => {
                    Ok(ConfirmOutcome::AlreadyConfirmed(order_id))
                }
                IntentOutcome::Changed(_) => Ok(ConfirmOutcome::AlreadyConfirmed(order_id)),
            };
        }
        if lifecycle.phase.is_terminal() {
            // B-49 (i): never emit INTENT_EXPIRED for an intent that is already
            // rejected or expired, whatever its clock says.
            return Err(OmsError::from(TransitionError::InvalidIntentTransition {
                from: lifecycle.phase,
                input: IntentInputKind::Confirm,
            }));
        }
        let order_id = self.new_order_id(now)?;
        match intent_transition(&lifecycle, &IntentInput::Confirm { order_id, now }) {
            Ok(IntentOutcome::AlreadyConfirmed(order_id)) => {
                return Ok(ConfirmOutcome::AlreadyConfirmed(order_id));
            }
            Ok(IntentOutcome::Changed(_)) => {}
            Err(TransitionError::TtlElapsed { expires_at, .. }) => {
                self.append(actor, book, LedgerEvent::IntentExpired { intent_id }, now)?;
                return Err(OmsError::Expired {
                    intent: intent_id,
                    expires_at,
                });
            }
            Err(source) => return Err(OmsError::from(source)),
        }

        let policy = self.effective_policy()?;
        let quote = self.fetch_quote(&intent.symbol)?;
        // P0-3: confirm re-risks at the same worst-case price as preview, and
        // against the quote as it is now. If the market has moved past the caps
        // the evaluation below refuses, and no order is created.
        let reference_price =
            risk_price(intent.order_type, intent.limit_price, intent.side, &quote)?;
        self.feed_book(&intent.symbol)?;
        self.ensure_day_rolled(now)?;
        // P0-2: the submitting book's own position decides "reducing".
        let portfolio = self.portfolio_for_risk(
            book,
            &intent.symbol,
            intent.side,
            intent.qty,
            intent.reduce_only,
        )?;
        let instrument =
            self.instruments
                .get(&intent.symbol)
                .cloned()
                .ok_or(OmsError::UnknownInstrument {
                    symbol: intent.symbol.clone(),
                })?;
        let context = self.eval_context(&policy, now)?;
        let request = PreviewRequest {
            book,
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            qty: intent.qty,
            limit_price: intent.limit_price,
            stop_price: intent.stop_price,
            trailing: intent
                .trailing_distance_bps
                .map(|distance_bps| TrailingStop { distance_bps }),
            time_force: intent.time_in_force,
            expires_at: intent.gtd_expires_at,
            reduce_only: intent.reduce_only,
            client_order_id: intent.client_order_id.clone(),
        };
        let evaluation = self.evaluate_risk(
            &request,
            &instrument,
            &quote,
            &portfolio,
            &policy,
            &context,
            actor,
        )?;
        if !evaluation.approved {
            let reasons = evaluation.blocked_reasons.clone();
            let reason = reasons.join("; ");
            self.append(
                actor,
                book,
                LedgerEvent::IntentRejected { intent_id, reason },
                now,
            )?;
            return Ok(ConfirmOutcome::Rejected { reasons });
        }

        let time_in_force = intent.time_in_force.unwrap_or(TimeInForce::Gtc);
        let expires_at = if time_in_force == TimeInForce::Gtd {
            Some(
                intent
                    .gtd_expires_at
                    .ok_or(OmsError::MissingExpiry { intent: intent_id })?,
            )
        } else {
            None
        };
        let trailing = if intent.order_type == OrderType::StopLoss && intent.stop_price.is_none() {
            Some(TrailingStop {
                distance_bps: intent
                    .trailing_distance_bps
                    .ok_or(OmsError::MissingTrailing { intent: intent_id })?,
            })
        } else {
            None
        };
        let requested_price = intent.limit_price.unwrap_or(reference_price);
        let order = Order {
            id: order_id,
            intent_id,
            client_order_id: intent.client_order_id.clone(),
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            time_in_force: intent.time_in_force,
            qty: intent.qty,
            filled_qty: Qty::ZERO,
            requested_price,
            stop_price: intent.stop_price,
            take_profit_price: intent.take_profit_price,
            stop_loss_price: intent.stop_loss_price,
            twap_slices: intent.twap_slices,
            twap_slices_done: None,
            fill_price: None,
            fee_usd: Decimal::ZERO,
            slippage_usd: Decimal::ZERO,
            status: OrderStatus::Submitted,
            mode: OperationalMode::Paper,
            provider: intent.provider,
            bot_id: intent.bot_id,
            reduce_only: intent.reduce_only,
            realized_pnl_usd: None,
            exit_reason: None,
            rejection_reason: None,
            created_at: now,
            updated_at: now,
        };
        let submit = SubmitRequest {
            client_order_id: intent.client_order_id.clone(),
            book,
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            qty: intent.qty,
            limit_price: intent.limit_price,
            stop_price: intent.stop_price,
            trailing,
            time_in_force,
            expires_at,
        };
        let confirmed_seq = self
            .projection
            .last_seq()
            .checked_add(1)
            .ok_or(OmsError::Overflow { what: "seq" })?;
        let confirmed_entry = self.prepare(
            actor,
            book,
            LedgerEvent::IntentConfirmed {
                intent_id,
                order_id,
            },
            None,
            now,
        )?;
        let submitted_entry = self.prepare(
            actor,
            book,
            LedgerEvent::OrderSubmitted {
                book,
                order: Box::new(order.clone()),
            },
            Some(confirmed_seq),
            now,
        )?;
        // Both events must be acceptable before the venue sees the order, so a
        // ledger refusal cannot leave a live order behind. They are also
        // appended in one transaction, so a crash cannot confirm an intent
        // without recording its order (the log is the truth on restart).
        self.dry_run_chain(&[confirmed_entry.clone(), submitted_entry.clone()])?;
        self.venue.submit(submit, order_id, now)?;
        if let Err(source) = self.commit_batch(&[confirmed_entry, submitted_entry]) {
            // The ledger refused the batch; take the venue order back rather
            // than leave an untracked live order. If the venue refuses too, the
            // order stays live with no ledger record, so report both failures
            // (B-58 (f)) instead of dropping the cancel error.
            if let Err(cancel) = self.venue.cancel(order_id, now) {
                return Err(OmsError::RollbackFailed {
                    order_id,
                    source: Box::new(source),
                    cancel,
                });
            }
            return Err(source);
        }
        self.orders.insert(order_id, order);
        Ok(ConfirmOutcome::Order(order_id))
    }

    /// Requests cancellation of a live order.
    ///
    /// The request is recorded as `ORDER_CANCEL_REQUESTED`; the venue's cancel
    /// becomes effective after its latency and [`pump`](Self::pump) appends the
    /// `ORDER_CANCELED` when it does.
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownOrder`], [`OmsError::ActorNotAllowed`],
    /// [`OmsError::OrderNotOpen`] for a terminal order, [`OmsError::Venue`]
    /// when the venue has no live order with that id, and the append errors of
    /// the private writer.
    pub fn cancel(
        &mut self,
        actor: Actor,
        order_id: OrderId,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        let state = self.order_state(order_id)?;
        check_actor_book(actor, state.book, "cancel")?;
        if !state.phase.is_open() {
            return Err(OmsError::OrderNotOpen {
                order: order_id,
                phase: state.phase,
            });
        }
        self.venue.cancel(order_id, now)?;
        let reason = format!("cancel requested by {actor}");
        self.append(
            actor,
            state.book,
            LedgerEvent::OrderCancelRequested { order_id, reason },
            now,
        )?;
        Ok(())
    }

    /// Feeds one trade print to the venue.
    ///
    /// The tape is the price path that triggers stops and fills resting limit
    /// orders (audit H1, D-042 (1)); a book update or a poll never fills them.
    /// The venue buffers whatever the print produces, and
    /// [`pump`](Self::pump) appends it.
    ///
    /// # Errors
    ///
    /// [`OmsError::Venue`] when the print is not positive or the matching
    /// arithmetic leaves the exact range.
    pub fn on_trade(&mut self, print: &TradePrint) -> Result<(), OmsError> {
        self.venue.on_trade(print)?;
        Ok(())
    }

    /// Replaces the venue's level-2 book for `book.symbol`.
    ///
    /// [`confirm`](Self::confirm) already feeds the quote source's book; this is
    /// for a live feed that pushes a newer snapshot between confirmations. The
    /// venue refuses a malformed or older book.
    ///
    /// # Errors
    ///
    /// [`OmsError::Venue`] for a malformed or stale book.
    pub fn on_book(&mut self, book: L2Book) -> Result<(), OmsError> {
        self.venue.on_book(book)?;
        Ok(())
    }

    /// Advances the venue to `now`, drains its events and appends their ledger
    /// entries in order.
    ///
    /// `Accepted → ORDER_ACCEPTED`; `Fill → ORDER_FILLED` plus a separate
    /// `FEE_CHARGED` (skipped when the fee is exactly zero, because a zero fee
    /// is a true fact with no effect on any balance); `Canceled →
    /// ORDER_CANCELED`; `Expired → ORDER_EXPIRED`. A venue refusal before any
    /// fill is `ORDER_REJECTED`, before or after acceptance (B-55 (a)); a refusal
    /// of a partly filled order is recorded as a cancel.
    /// Each entry's `at` is the venue event's own instant, never `now`.
    ///
    /// # Errors
    ///
    /// [`OmsError::Venue`] when `advance` fails, [`OmsError::UnknownOrder`] for
    /// an event naming an order the epoch does not hold, and the append errors
    /// of the private writer.
    pub fn pump(&mut self, now: Timestamp) -> Result<Vec<VenueEvent>, OmsError> {
        let now = truncate(now);
        self.venue.advance(now)?;
        let events = self.venue.drain();
        for event in &events {
            self.apply_venue_event(event)?;
        }
        self.buffered.extend(events.iter().cloned());
        self.release_finished_flattens();
        Ok(events)
    }

    /// Runs the periodic work: the lazy day roll, funding and borrow accrual on
    /// interval boundaries, then the venue pump.
    ///
    /// Accrual is settled **before** the tick's fills are applied: a fill
    /// rewrites the position's `updated_at`, and funding must never be anchored
    /// to it. The checkpoint is the last boundary settled for the
    /// `(book, symbol)` pair, initialised at `floor(opened_at / interval)` for
    /// a new position, so fills can neither evade a boundary nor skip one.
    ///
    /// A perpetual position accrues [`funding`] once per elapsed
    /// [`FundingModel::interval`]; a negative position accrues [`borrow`] once
    /// per elapsed [`BorrowModel::interval`]. A multi-interval gap is charged
    /// as one exact event for the whole number of intervals, and the checkpoint
    /// moves to the last settled boundary, so no interval is charged twice. A
    /// position without a mark is skipped (its amount cannot be computed) and
    /// retried on the next tick.
    ///
    /// # Errors
    ///
    /// The errors of the private day roll and
    /// [`pump`](Self::pump), and the private append, plus
    /// [`OmsError::Overflow`] for a non-positive interval or an amount outside
    /// the exact range, and [`OmsError::Venue`] from a funding or borrow model.
    pub fn tick(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let now = truncate(now);
        self.ensure_day_rolled(now)?;
        self.accrue(now)?;
        self.pump(now)?;
        Ok(())
    }

    /// Sets the effective kill switch and performs the level's obligations.
    ///
    /// `HALT_NEW` and `FLATTEN` refuse new risk while a reduce-only order still
    /// passes; `FLATTEN` also cancels every open order and submits a
    /// reduce-only market order for every open position, returning those order
    /// ids; `DISCONNECT` additionally cancels every open order and refuses
    /// everything but reads (D-049 (5)).
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for a non-operator/system actor, plus the
    /// errors of [`flatten`](Self::flatten), [`cancel`](Self::cancel) and
    /// the append errors of the private writer.
    pub fn set_kill_switch(
        &mut self,
        actor: Actor,
        level: Option<KillSwitchLevel>,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        let now = truncate(now);
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                BookId::Manual,
                "set the kill switch",
                "account-level events are operator/system only",
            ));
        }
        let reason = format!("set by {actor}");
        self.append(
            actor,
            BookId::Manual,
            LedgerEvent::KillSwitchSet { level, reason },
            now,
        )?;
        let mut orders = Vec::new();
        match level {
            Some(KillSwitchLevel::Flatten) => {
                for book in self.books()? {
                    orders.extend(self.flatten(actor, book, now)?);
                }
            }
            Some(KillSwitchLevel::Disconnect) => {
                for book in self.books()? {
                    for order_id in self.open_orders_on(book)? {
                        self.cancel(actor, order_id, now)?;
                    }
                }
            }
            _ => {}
        }
        Ok(orders)
    }

    /// Cancels every open order on `book` and submits a reduce-only market
    /// order that closes every open position there.
    ///
    /// The quantity is the absolute position, the side is opposite, and a
    /// position whose mark is missing is an error, never a zero price. The
    /// returned ids are the flatten orders, in book and symbol order. A position
    /// that already has a working flatten order gets that order back, and no
    /// second close is submitted (B-53).
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`], [`OmsError::MissingMark`] for a position
    /// without a mark, [`OmsError::FlattenRejected`] when the risk re-check
    /// blocks a flat order, plus the errors of [`cancel`](Self::cancel) and
    /// [`confirm`](Self::confirm).
    pub fn flatten(
        &mut self,
        actor: Actor,
        book: BookId,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        let now = truncate(now);
        check_actor_book(actor, book, "flatten")?;
        self.release_finished_flattens();
        for order_id in self.open_orders_on(book)? {
            // A working close is kept, not canceled: the venue may still fill it
            // before a cancel lands (B-53).
            if !self.flattening.values().any(|working| *working == order_id) {
                self.cancel(actor, order_id, now)?;
            }
        }
        let mut orders = Vec::new();
        for (symbol, qty) in self.open_positions_on(book)? {
            if let Some(working) = self.flattening.get(&(book, symbol.clone())) {
                // A second flatten before pump reuses the working close (B-53).
                orders.push(*working);
                continue;
            }
            self.mark_price(&symbol)?;
            let side = if qty.is_positive() {
                OrderSide::Sell
            } else {
                OrderSide::Buy
            };
            let quantity = qty.checked_abs().map_err(|_| OmsError::Overflow {
                what: "flatten quantity",
            })?;
            let request = PreviewRequest {
                book,
                symbol: symbol.clone(),
                side,
                order_type: OrderType::Market,
                qty: quantity,
                limit_price: None,
                stop_price: None,
                trailing: None,
                time_force: Some(TimeInForce::Ioc),
                expires_at: None,
                reduce_only: true,
                client_order_id: self.fresh_client_id("flatten")?,
            };
            let intent = self.preview(actor, request, now)?;
            match self.confirm(actor, intent.id, now)? {
                ConfirmOutcome::Order(order_id) | ConfirmOutcome::AlreadyConfirmed(order_id) => {
                    self.flattening.insert((book, symbol), order_id);
                    orders.push(order_id);
                }
                ConfirmOutcome::Rejected { reasons } => {
                    return Err(OmsError::FlattenRejected {
                        book,
                        reason: reasons.join("; "),
                    });
                }
            }
        }
        Ok(orders)
    }

    // --- internals ---------------------------------------------------------

    /// Drops every working flatten whose order has reached a terminal phase, so
    /// a later flatten of the same position submits a fresh close (B-53).
    fn release_finished_flattens(&mut self) {
        let finished: Vec<(BookId, String)> = self
            .flattening
            .iter()
            .filter(|(_, order_id)| {
                !self
                    .order_state(**order_id)
                    .is_ok_and(|state| state.phase.is_open())
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in finished {
            self.flattening.remove(&key);
        }
    }

    /// Wraps `event` in an entry for the current epoch, truncates `at` and
    /// enforces the actor and book rules.
    fn prepare(
        &self,
        actor: Actor,
        book: BookId,
        event: LedgerEvent,
        causation_seq: Option<u64>,
        at: Timestamp,
    ) -> Result<LedgerEntry, OmsError> {
        enforce_actor(actor, book, &event, "write")?;
        if let Some(event_book) = event.book()
            && event_book != book
        {
            return Err(OmsError::BookMismatch { book, event_book });
        }
        let account =
            self.projection
                .account(&self.config.account)
                .ok_or(OmsError::AccountNotOpen {
                    account: self.config.account,
                })?;
        Ok(LedgerEntry {
            at: truncate(at),
            actor,
            account: self.config.account,
            epoch: account.epoch,
            correlation: correlation_of(&event),
            causation_seq,
            event,
        })
    }

    /// The opening entry, before the account exists in the projection.
    fn prepare_opening(&self, starting_cash: Money, at: Timestamp) -> LedgerEntry {
        LedgerEntry {
            at: truncate(at),
            actor: Actor::Operator,
            account: self.config.account,
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash,
                timezone: self.config.timezone.clone(),
            },
        }
    }

    /// Dry-runs `entry`, appends it, applies it and snapshots when due.
    fn commit(&mut self, entry: &LedgerEntry) -> Result<u64, OmsError> {
        let seq = self
            .projection
            .last_seq()
            .checked_add(1)
            .ok_or(OmsError::Overflow { what: "seq" })?;
        let mut trial = self.projection.clone();
        trial.apply_entry(seq, entry)?;
        let stored = self.store.append(entry)?;
        self.projection.apply_entry(seq, &stored.entry)?;
        if let Some(every) = self.config.snapshot_every {
            self.store.maybe_snapshot(&self.projection, every)?;
        }
        Ok(seq)
    }

    /// Dry-runs and appends several entries in one store transaction.
    ///
    /// The entries are applied to the live projection only after the whole
    /// batch committed, so a multi-event operation (for example
    /// `INTENT_CONFIRMED` plus `ORDER_SUBMITTED`) is atomic in the log: a crash
    /// can never leave the confirmed intent without its order.
    fn commit_batch(&mut self, entries: &[LedgerEntry]) -> Result<(), OmsError> {
        let start = self
            .projection
            .last_seq()
            .checked_add(1)
            .ok_or(OmsError::Overflow { what: "seq" })?;
        let mut trial = self.projection.clone();
        for (offset, entry) in entries.iter().enumerate() {
            let seq = start
                .checked_add(
                    u64::try_from(offset).map_err(|_| OmsError::Overflow { what: "batch seq" })?,
                )
                .ok_or(OmsError::Overflow { what: "batch seq" })?;
            trial.apply_entry(seq, entry)?;
        }
        let stored = self.store.append_batch(entries)?;
        for (offset, event) in stored.iter().enumerate() {
            let seq = start
                .checked_add(
                    u64::try_from(offset).map_err(|_| OmsError::Overflow { what: "batch seq" })?,
                )
                .ok_or(OmsError::Overflow { what: "batch seq" })?;
            self.projection.apply_entry(seq, &event.entry)?;
        }
        if let Some(every) = self.config.snapshot_every {
            self.store.maybe_snapshot(&self.projection, every)?;
        }
        Ok(())
    }

    /// Dry-runs a chain of entries against one clone, so a multi-event
    /// operation can be validated before its first write.
    fn dry_run_chain(&self, entries: &[LedgerEntry]) -> Result<(), OmsError> {
        let mut trial = self.projection.clone();
        let mut seq = trial.last_seq();
        for entry in entries {
            seq = seq
                .checked_add(1)
                .ok_or(OmsError::Overflow { what: "seq" })?;
            trial.apply_entry(seq, entry)?;
        }
        Ok(())
    }

    /// Applies the actor rules and appends one event through [`commit`].
    fn append(
        &mut self,
        actor: Actor,
        book: BookId,
        event: LedgerEvent,
        at: Timestamp,
    ) -> Result<u64, OmsError> {
        let entry = self.prepare(actor, book, event, None, at)?;
        self.commit(&entry)
    }

    /// Rolls the trading day when the epoch has none or the local date
    /// advanced, appending `DAY_ROLLED` with the equity at that instant.
    fn ensure_day_rolled(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let Some(account) = self.projection.account(&self.config.account) else {
            return Err(OmsError::AccountNotOpen {
                account: self.config.account,
            });
        };
        let timezone = account.timezone.clone();
        let currency = account.currency;
        let last = account.ledger.day.as_ref().map(|day| day.trading_day);
        let today = trading_day(now, &timezone).map_err(|source| OmsError::InvalidOrder {
            reason: format!("unknown trading-day time zone: {source}"),
        })?;
        if last.is_some_and(|last| today <= last) {
            return Ok(());
        }
        let equity = self
            .projection
            .valuation(&self.config.account)?
            .total
            .equity;
        let start = Money::new(equity, currency).map_err(|_| OmsError::Overflow {
            what: "start-of-day equity",
        })?;
        self.append(
            Actor::System,
            BookId::Manual,
            LedgerEvent::DayRolled {
                trading_day: today,
                timezone,
                start_of_day_equity: start,
            },
            now,
        )?;
        Ok(())
    }

    /// The effective policy: the ledger's policy if one was set, otherwise the
    /// one passed to [`open`](Self::open), with the account's kill switch
    /// layered on top (D-049 (5)).
    fn effective_policy(&self) -> Result<RiskPolicy, OmsError> {
        let account = self.account_state()?;
        let mut policy = account
            .risk_policy
            .clone()
            .unwrap_or_else(|| self.policy.clone());
        if let Some(level) = account.kill_switch {
            policy.kill_switch_level = Some(level);
        }
        Ok(policy)
    }

    /// Validates the order shape against the venue's rules and returns the
    /// instrument metadata.
    #[allow(clippy::too_many_lines)]
    fn validated_instrument(
        &self,
        request: &PreviewRequest,
        now: Timestamp,
    ) -> Result<Instrument, OmsError> {
        let instrument =
            self.instruments
                .get(&request.symbol)
                .cloned()
                .ok_or(OmsError::UnknownInstrument {
                    symbol: request.symbol.clone(),
                })?;
        if !request.qty.is_positive() {
            return Err(OmsError::InvalidOrder {
                reason: format!("quantity {} is not positive", request.qty),
            });
        }
        match request.side {
            OrderSide::Buy | OrderSide::Sell => {}
            other => {
                return Err(OmsError::InvalidOrder {
                    reason: format!("unsupported order side {other:?}"),
                });
            }
        }
        let positive = |what: &str, price: Option<Price>| -> Result<Option<Price>, OmsError> {
            match price {
                Some(price) if price.is_positive() => Ok(Some(price)),
                Some(price) => Err(OmsError::InvalidOrder {
                    reason: format!("{what} must be positive, got {price}"),
                }),
                None => Ok(None),
            }
        };
        let limit_price = positive("a limit price", request.limit_price)?;
        let stop_price = positive("a stop price", request.stop_price)?;
        match request.order_type {
            OrderType::Market => {
                if limit_price.is_some() || stop_price.is_some() || request.trailing.is_some() {
                    return Err(OmsError::InvalidOrder {
                        reason: "a market order carries no limit, stop or trailing distance"
                            .to_owned(),
                    });
                }
            }
            OrderType::Limit => {
                if limit_price.is_none() {
                    return Err(OmsError::InvalidOrder {
                        reason: "a limit order needs a limit price".to_owned(),
                    });
                }
                if stop_price.is_some() || request.trailing.is_some() {
                    return Err(OmsError::InvalidOrder {
                        reason: "a limit order carries no stop or trailing distance".to_owned(),
                    });
                }
            }
            OrderType::StopLoss => {
                if limit_price.is_some() {
                    return Err(OmsError::InvalidOrder {
                        reason: "a stop-loss order has no limit price; use a stop-limit".to_owned(),
                    });
                }
                match (stop_price, request.trailing) {
                    (Some(_), None) => {}
                    (None, Some(trailing)) if (1..10_000).contains(&trailing.distance_bps) => {}
                    _ => {
                        return Err(OmsError::InvalidOrder {
                            reason: "a stop-loss order needs one positive stop price or one \
                                     trailing distance between 1 and 9,999 bps"
                                .to_owned(),
                        });
                    }
                }
            }
            OrderType::StopLimit => {
                if stop_price.is_none() || limit_price.is_none() {
                    return Err(OmsError::InvalidOrder {
                        reason: "a stop-limit order needs a stop price and a limit price"
                            .to_owned(),
                    });
                }
                if request.trailing.is_some() {
                    return Err(OmsError::InvalidOrder {
                        reason: "a stop-limit order cannot trail".to_owned(),
                    });
                }
            }
            other => {
                return Err(OmsError::InvalidOrder {
                    reason: format!("{other:?} orders need the T12 execution planners"),
                });
            }
        }
        let time_in_force = request.time_force.unwrap_or(TimeInForce::Gtc);
        match (request.order_type, time_in_force) {
            (OrderType::Market, TimeInForce::PostOnly) => {
                return Err(OmsError::InvalidOrder {
                    reason: "a post-only order must be a limit order".to_owned(),
                });
            }
            (OrderType::Market, TimeInForce::Gtd) => {
                return Err(OmsError::InvalidOrder {
                    reason: "a market order cannot rest until a GTD expiry".to_owned(),
                });
            }
            (OrderType::StopLoss | OrderType::StopLimit, tif)
                if !matches!(tif, TimeInForce::Gtc | TimeInForce::Gtd) =>
            {
                return Err(OmsError::InvalidOrder {
                    reason: "a stop order rests until it triggers; it honours GTC or GTD only"
                        .to_owned(),
                });
            }
            _ => {}
        }
        match (time_in_force, request.expires_at) {
            (TimeInForce::Gtd, Some(expires_at)) => {
                if truncate(expires_at) <= now {
                    return Err(OmsError::InvalidOrder {
                        reason: "a GTD expiry must be after the preview instant".to_owned(),
                    });
                }
            }
            (TimeInForce::Gtd, None) => {
                return Err(OmsError::InvalidOrder {
                    reason: "a GTD order needs an expires_at instant".to_owned(),
                });
            }
            (_, Some(_)) => {
                return Err(OmsError::InvalidOrder {
                    reason: "expires_at belongs to a GTD order only".to_owned(),
                });
            }
            (_, None) => {}
        }
        Ok(instrument)
    }

    /// Fetches `symbol`'s quote, refusing a missing or non-positive price.
    fn fetch_quote(&self, symbol: &str) -> Result<MarketQuote, OmsError> {
        match self.quotes.quote(symbol) {
            Ok(Some(quote)) if positive_price(&quote).is_some() => Ok(quote),
            Ok(_) => Err(OmsError::NoQuote {
                symbol: symbol.to_owned(),
            }),
            Err(source) => Err(OmsError::Quote {
                symbol: symbol.to_owned(),
                source,
            }),
        }
    }

    /// Feeds the latest book to the venue before a submission.
    ///
    /// A missing book is left to the venue, which refuses a submit without one
    /// with [`VenueError::NoBook`]. A book older than the venue's stored one is
    /// ignored: the venue already has a newer market.
    fn feed_book(&mut self, symbol: &str) -> Result<(), OmsError> {
        let book = match self.quotes.book(symbol) {
            Ok(book) => book,
            Err(source) => {
                return Err(OmsError::Quote {
                    symbol: symbol.to_owned(),
                    source,
                });
            }
        };
        if let Some(book) = book {
            match self.venue.on_book(book) {
                Ok(()) | Err(VenueError::StaleBook { .. }) => {}
                Err(source) => return Err(OmsError::Venue { source }),
            }
        }
        Ok(())
    }

    /// The blackout-aware evaluation context for `policy` at `now`.
    fn eval_context(&self, policy: &RiskPolicy, now: Timestamp) -> Result<EvalContext, OmsError> {
        // The calendar is consulted only while the window is on: an unset
        // calendar must not refuse orders the policy does not blackout-check.
        let events = if policy.blackout_window_enabled {
            self.blackout
                .events(now)
                .map_err(|source| OmsError::Blackout { source })?
        } else {
            Vec::new()
        };
        Ok(EvalContext::for_policy(policy, now, events.iter()))
    }

    /// Runs the pre-trade evaluator with the subject's budget when one exists.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_risk(
        &self,
        request: &PreviewRequest,
        instrument: &Instrument,
        quote: &MarketQuote,
        portfolio: &PortfolioState,
        policy: &RiskPolicy,
        context: &EvalContext,
        actor: Actor,
    ) -> Result<RiskEvaluation, OmsError> {
        let order_price = risk_price(request.order_type, request.limit_price, request.side, quote)?;
        // P0-2: the book that would take the risk answers whether the order
        // reduces; never the account-wide net, which lets one book's position
        // buy cover for another's.
        let book_position_qty = self.book_position(request.book, &request.symbol)?;
        let pre_trade = PreTradeRequest {
            instrument,
            quote,
            portfolio,
            policy,
            side: request.side,
            qty: request.qty,
            order_price,
            spread_bps: quote_spread_bps(quote),
            reduce_only: request.reduce_only,
            book_position_qty,
            requested_mode: RequestedMode::Paper,
        };
        // A reduce-only order only closes exposure, so budgets do not gate it.
        // A budget that refused a close (a bot that spent its daily loss, or an
        // expired bot) would leave the position open exactly when the kill
        // switch or the flatten must close it (reviewer finding 2; budget.rs
        // leaves closing to the engine's FLATTEN action).
        if request.reduce_only {
            return Ok(evaluate_corrected(&pre_trade, context));
        }
        // A bot's book spends the bot's budget even when the operator confirms
        // its order; an agent's budget follows the agent actor.
        let subject = match actor {
            Actor::Bot(bot) => Some(BudgetSubject::Bot(bot)),
            Actor::Agent(agent) => Some(BudgetSubject::Agent(agent)),
            _ => bot_of(request.book).map(BudgetSubject::Bot),
        };
        let account = self.account_state()?;
        let Some((subject, budget)) = subject.and_then(|subject| {
            account
                .budgets
                .get(&subject)
                .copied()
                .map(|budget| (subject, budget))
        }) else {
            return Ok(evaluate_corrected(&pre_trade, context));
        };
        let usage = self.budget_usage(&subject)?;
        let today = account
            .ledger
            .day
            .as_ref()
            .map(|day| day.trading_day)
            .ok_or(OmsError::Ledger {
                source: ProjectionError::NoTradingDay {
                    seq: self.projection.last_seq(),
                    account: self.config.account,
                },
            })?;
        let budget_context = BudgetContext {
            subject: &subject,
            budget: &budget,
            usage: &usage,
            today,
        };
        Ok(evaluate_corrected_with_budget(
            &pre_trade,
            context,
            &budget_context,
        ))
    }

    /// The ledger-derived counters one budget reads.
    ///
    /// `orders_today` counts orders the subject's book already submitted today.
    /// `loss_today` is the account's equity loss since the day opened, which is
    /// conservative because it includes unrealized `PnL`; the ledger does not
    /// keep a per-day realized total.
    fn budget_usage(&self, subject: &BudgetSubject) -> Result<BudgetUsage, OmsError> {
        let account = self.account_state()?;
        let day = account.ledger.day.as_ref().ok_or(OmsError::Ledger {
            source: ProjectionError::NoTradingDay {
                seq: self.projection.last_seq(),
                account: self.config.account,
            },
        })?;
        let today = day.trading_day;
        let timezone = account.timezone.clone();
        let mut orders_today: u32 = 0;
        for order in account.ledger.orders.values() {
            if let BudgetSubject::Bot(bot) = subject
                && order.book != BookId::Bot(*bot)
            {
                continue;
            }
            let order_day = trading_day(order.submitted_at, &timezone).map_err(|source| {
                OmsError::InvalidOrder {
                    reason: format!("unknown trading-day time zone: {source}"),
                }
            })?;
            if order_day == today {
                orders_today = orders_today.checked_add(1).ok_or(OmsError::Overflow {
                    what: "orders today",
                })?;
            }
        }
        let equity = self
            .projection
            .valuation(&self.config.account)?
            .total
            .equity;
        let loss = day
            .start_of_day_equity
            .checked_sub(equity)
            .ok_or(OmsError::Overflow { what: "daily loss" })?;
        let loss_today = if loss > Decimal::ZERO {
            Money::new(loss, account.currency)
                .map_err(|_| OmsError::Overflow { what: "daily loss" })?
        } else {
            Money::zero(account.currency)
        };
        Ok(BudgetUsage {
            trading_day: today,
            orders_today,
            loss_today,
        })
    }

    /// The portfolio the evaluator reads, with the reduce-only fallback of
    /// D-049 (4) when the ratio denominators are not positive.
    ///
    /// The fallback is allowed only for an order that strictly reduces the
    /// *submitting book's* own position (P0-2): an account the projection cannot
    /// value must not let a flat book buy cover for another book's exposure.
    fn portfolio_for_risk(
        &self,
        book: BookId,
        symbol: &str,
        side: OrderSide,
        qty: Qty,
        reduce_only: bool,
    ) -> Result<PortfolioState, OmsError> {
        match self.projection.to_portfolio_state(&self.config.account) {
            Ok(portfolio) => Ok(portfolio),
            Err(ProjectionError::UndefinedRatio { .. })
                if reduce_only && self.strictly_reduces(book, symbol, side, qty)? =>
            {
                self.fallback_portfolio()
            }
            Err(source) => Err(OmsError::Ledger { source }),
        }
    }

    /// The submitting book's own signed position in `symbol` (P0-2).
    ///
    /// Only this book's `(book, symbol)` row is read; another book's position is
    /// never summed in, because the book that would take the risk is the only
    /// one that can answer whether an order reduces it. A book that is present
    /// with no row for the symbol is flat.
    ///
    /// The projection writes a book's row with the first flow, fill, funding or
    /// borrow that lands on it — its fold models an absent row as an empty book —
    /// so an absent *bot* row is an empty book and reads as [`Qty::ZERO`]. The
    /// manual book is written when the epoch opens and can never be absent; if
    /// it is, the epoch is corrupt and the order is refused rather than risked
    /// against a position the ledger does not hold.
    fn book_position(&self, book: BookId, symbol: &str) -> Result<Qty, OmsError> {
        let account = self.account_state()?;
        match account.ledger.books.get(&book) {
            Some(state) => Ok(state
                .positions
                .get(symbol)
                .map_or(Qty::ZERO, |position| position.qty)),
            None if matches!(book, BookId::Bot(_)) => Ok(Qty::ZERO),
            None => Err(OmsError::InvalidOrder {
                reason: format!(
                    "the {book} book has no row in this epoch, so the position in {symbol} is unknown"
                ),
            }),
        }
    }

    /// Whether `side`/`qty` strictly reduces `book`'s own position in `symbol`,
    /// using the evaluator's exact definition. Positions of other books are
    /// never summed in (P0-2).
    fn strictly_reduces(
        &self,
        book: BookId,
        symbol: &str,
        side: OrderSide,
        qty: Qty,
    ) -> Result<bool, OmsError> {
        let current = self.book_position(book, symbol)?.amount();
        let delta = match side {
            OrderSide::Buy => qty.amount(),
            OrderSide::Sell => {
                Decimal::ZERO
                    .checked_sub(qty.amount())
                    .ok_or(OmsError::Overflow {
                        what: "order quantity",
                    })?
            }
            _ => return Ok(false),
        };
        Ok(!current.is_zero()
            && sign(delta) == -sign(current)
            && qty.amount().abs() <= current.abs())
    }

    /// A [`PortfolioState`] with zeros for the ratios the projection cannot
    /// compute, used only for a strictly reducing order (D-049 (4)).
    fn fallback_portfolio(&self) -> Result<PortfolioState, OmsError> {
        let account = self.account_state()?;
        let valuation = self.projection.valuation(&self.config.account)?;
        let day = account.ledger.day.as_ref().ok_or(OmsError::Ledger {
            source: ProjectionError::NoTradingDay {
                seq: self.projection.last_seq(),
                account: self.config.account,
            },
        })?;
        let equity = valuation.total.equity;
        let peak = account
            .ledger
            .peak_equity
            .map_or(equity, |peak| peak.max(equity));
        let mut positions = Vec::with_capacity(valuation.total.positions.len());
        for line in &valuation.total.positions {
            let average = line
                .avg_entry
                .round_dp_with_strategy(MAX_PRICE_SCALE, RoundingStrategy::MidpointNearestEven);
            let avg_entry_price = Price::new(average).map_err(|_| OmsError::Overflow {
                what: "position average entry price",
            })?;
            positions.push(Position {
                symbol: line.symbol.clone(),
                qty: line.qty,
                avg_entry_price,
                mark_price: line.mark,
                market_value_usd: line.market_value,
                unrealized_pnl_usd: line.unrealized_pnl,
                unrealized_pnl_pct: 0.0,
                realized_pnl_usd: line.realized_pnl,
                fees_paid_usd: line.fees_paid,
                stop_loss_price: None,
                take_profit_price: None,
                bot_id: bot_of(line.book),
                opened_at: line.opened_at,
                updated_at: line.updated_at,
            });
        }
        let open_orders = account
            .ledger
            .orders
            .values()
            .filter(|order| order.phase.is_open())
            .count();
        let filled_orders = account
            .ledger
            .orders
            .values()
            .filter(|order| order.phase == OrderPhase::Filled)
            .count();
        let count = |what: &'static str, value: usize| -> Result<u32, OmsError> {
            u32::try_from(value).map_err(|_| OmsError::Overflow { what })
        };
        Ok(PortfolioState {
            mode: OperationalMode::Paper,
            starting_capital_usd: account.ledger.starting_cash,
            net_deposits_usd: account
                .ledger
                .deposits
                .checked_sub(account.ledger.withdrawals)
                .ok_or(OmsError::Overflow {
                    what: "net deposits",
                })?,
            cash_balance_usd: valuation.total.cash,
            locked_margin_usd: valuation.total.locked_margin,
            equity_usd: equity,
            realized_pnl_usd: valuation.total.realized_pnl,
            unrealized_pnl_usd: valuation.total.unrealized_pnl,
            total_fees_usd: valuation.total.fees,
            peak_equity_usd: peak,
            drawdown_pct: 0.0,
            daily_start_equity_usd: day.start_of_day_equity,
            daily_pnl_pct: 0.0,
            leverage: 0.0,
            positions,
            equity_history: Vec::new(),
            attribution: Vec::new(),
            open_orders_count: count("open orders", open_orders)?,
            filled_orders_count: count("filled orders", filled_orders)?,
            updated_at: account.last_at,
        })
    }

    /// Maps one venue event to its ledger entries.
    fn apply_venue_event(&mut self, event: &VenueEvent) -> Result<(), OmsError> {
        match event {
            VenueEvent::Accepted {
                order_id,
                venue_order_id,
                at,
            } => {
                let book = self.order_book(*order_id)?;
                // A reopened service re-registers still-live orders with the
                // venue (REM-T04a), so the first pump after a restart carries
                // their accept acknowledgement again. The log already recorded
                // it, and a second ORDER_ACCEPTED would be an invalid
                // Submitted -> Accepted transition, so the acknowledgement is
                // absorbed. The venue's new identifier is not persisted: the
                // ledger keeps the one it accepted originally.
                if self.order_state(*order_id)?.phase == OrderPhase::Submitted {
                    self.append(
                        Actor::System,
                        book,
                        LedgerEvent::OrderAccepted {
                            order_id: *order_id,
                            venue_order_id: Some(venue_order_id.clone()),
                        },
                        *at,
                    )?;
                }
            }
            VenueEvent::Fill(draft) => self.apply_fill(draft)?,
            VenueEvent::Canceled { order_id, at } => {
                let book = self.order_book(*order_id)?;
                self.append(
                    Actor::System,
                    book,
                    LedgerEvent::OrderCanceled {
                        order_id: *order_id,
                    },
                    *at,
                )?;
            }
            VenueEvent::Expired { order_id, at, .. } => {
                let book = self.order_book(*order_id)?;
                self.append(
                    Actor::System,
                    book,
                    LedgerEvent::OrderExpired {
                        order_id: *order_id,
                    },
                    *at,
                )?;
            }
            VenueEvent::Rejected {
                order_id,
                reason,
                at,
            } => {
                let book = self.order_book(*order_id)?;
                let phase = self.order_state(*order_id)?.phase;
                // A refusal before any fill is a rejection, whether it came
                // before acceptance or after it: the paper venue decides FOK,
                // post-only and a triggered stop against the book after
                // acceptance (B-55 (a), D-054). A partly filled order has no
                // rejection to record, so its refusal stays a cancel.
                if matches!(phase, OrderPhase::Submitted | OrderPhase::Accepted) {
                    self.append(
                        Actor::System,
                        book,
                        LedgerEvent::OrderRejected {
                            order_id: *order_id,
                            reason: reason.clone(),
                        },
                        *at,
                    )?;
                } else {
                    self.append(
                        Actor::System,
                        book,
                        LedgerEvent::OrderCanceled {
                            order_id: *order_id,
                        },
                        *at,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Appends `ORDER_FILLED` and, for a positive fee, a separate
    /// `FEE_CHARGED`.
    fn apply_fill(&mut self, draft: &FillDraft) -> Result<(), OmsError> {
        let order = self
            .orders
            .get(&draft.order_id)
            .cloned()
            .ok_or(OmsError::UnknownOrder {
                order: draft.order_id,
            })?;
        let fill_id = self.new_fill_id(draft.at)?;
        let fill = Fill {
            id: fill_id,
            order_id: draft.order_id,
            intent_id: Some(order.intent_id),
            client_order_id: order.client_order_id.clone(),
            symbol: order.symbol.clone(),
            side: order.side,
            qty: draft.qty,
            fill_price: draft.price,
            fee_usd: draft.fee.amount.amount(),
            slippage_usd: Decimal::ZERO,
            realized_pnl_usd: None,
            provider: order.provider,
            bot_id: order.bot_id,
            filled_at: draft.at,
        };
        let book = book_of(order.bot_id);
        let fill_seq = self.append(
            Actor::System,
            book,
            LedgerEvent::OrderFilled {
                book,
                fill: Box::new(fill),
            },
            draft.at,
        )?;
        if draft.fee.amount.is_zero() {
            // A zero fee changes no balance and no fee total; the fill's own
            // `fee_usd` already records it. Appending `FEE_CHARGED 0` would only
            // add noise to every replay.
            return Ok(());
        }
        let entry = self.prepare(
            Actor::System,
            book,
            LedgerEvent::FeeCharged {
                book,
                order_id: draft.order_id,
                fill_id,
                amount: draft.fee.amount,
            },
            Some(fill_seq),
            draft.at,
        )?;
        self.commit(&entry)?;
        Ok(())
    }

    /// Charges funding and borrow for every position whose interval elapsed.
    fn accrue(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let account = self.account_state()?.clone();
        let mut work = Vec::new();
        for (book, state) in &account.ledger.books {
            for (symbol, position) in &state.positions {
                let Some(mark) = account.marks.get(symbol) else {
                    continue;
                };
                let Some(instrument) = self.instruments.get(symbol) else {
                    continue;
                };
                work.push((
                    *book,
                    symbol.clone(),
                    position.clone(),
                    *mark,
                    instrument.instrument_type,
                ));
            }
        }
        for (book, symbol, position, mark, instrument_type) in work {
            if instrument_type == InstrumentType::Perpetual {
                let draft = funding(position.qty, mark.price, &self.funding_model)?;
                self.accrue_one(true, book, &symbol, position.opened_at, draft, now)?;
            }
            if position.qty.is_negative() {
                let draft = borrow(position.qty, mark.price, &self.borrow_model)?;
                self.accrue_one(false, book, &symbol, position.opened_at, draft, now)?;
            }
        }
        Ok(())
    }

    /// Appends one accrual covering every whole interval boundary at or before
    /// `now` that this position has not been charged for yet.
    ///
    /// The checkpoint is the last boundary settled for the `(book, symbol)`,
    /// never the position's last fill: a fill can never push the anchor past a
    /// boundary and let the position evade funding. A new position is anchored
    /// at `floor(position_opened / interval)`, so a boundary at or before the
    /// fill that opened it is never charged retroactively, and a position
    /// closed before the next boundary accrues nothing because it is absent
    /// from the projection.
    fn accrue_one(
        &mut self,
        is_funding: bool,
        book: BookId,
        symbol: &str,
        position_opened: Timestamp,
        per_interval: Money,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        if per_interval.is_zero() {
            return Ok(());
        }
        let interval = if is_funding {
            self.funding_model.interval
        } else {
            self.borrow_model.interval
        };
        let interval_ms = interval.as_millis();
        if interval_ms <= 0 {
            return Err(OmsError::Overflow {
                what: "accrual interval",
            });
        }
        let key = (book, symbol.to_owned());
        let last = if is_funding {
            self.last_funding.get(&key).copied()
        } else {
            self.last_borrow.get(&key).copied()
        };
        let opened_index = boundary_index(position_opened.as_millisecond(), interval_ms);
        let settled_index = last.map_or(opened_index, |at| {
            boundary_index(at.as_millisecond(), interval_ms)
        });
        // A boundary at or before the fill that opened the position is never
        // charged to it, whatever an earlier position left behind.
        let checkpoint = settled_index.max(opened_index);
        let current_index = boundary_index(now.as_millisecond(), interval_ms);
        let Some(periods) = current_index.checked_sub(checkpoint) else {
            return Err(OmsError::Overflow {
                what: "accrual interval count",
            });
        };
        if periods <= 0 {
            return Ok(());
        }
        let periods_i64 = i64::try_from(periods).map_err(|_| OmsError::Overflow {
            what: "accrual interval count",
        })?;
        let total = per_interval
            .checked_mul(Decimal::from(periods_i64))
            .map_err(|_| OmsError::Overflow {
                what: "accrual amount",
            })?;
        if total.is_zero() {
            return Ok(());
        }
        let boundary_ms = current_index
            .checked_mul(interval_ms)
            .ok_or(OmsError::Overflow {
                what: "accrual boundary",
            })?;
        let boundary = Timestamp::from_millisecond(i64::try_from(boundary_ms).map_err(|_| {
            OmsError::Overflow {
                what: "accrual boundary",
            }
        })?)
        .map_err(|_| OmsError::Overflow {
            what: "accrual boundary",
        })?;
        if is_funding {
            self.append(
                Actor::System,
                book,
                LedgerEvent::FundingAccrued {
                    book,
                    symbol: symbol.to_owned(),
                    cash_delta: total,
                },
                now,
            )?;
            self.last_funding.insert(key, boundary);
        } else {
            self.append(
                Actor::System,
                book,
                LedgerEvent::BorrowCharged {
                    book,
                    symbol: symbol.to_owned(),
                    amount: total,
                },
                now,
            )?;
            self.last_borrow.insert(key, boundary);
        }
        Ok(())
    }

    /// The projection's state for the configured account.
    fn account_state(&self) -> Result<&AccountState, OmsError> {
        self.projection
            .account(&self.config.account)
            .ok_or(OmsError::AccountNotOpen {
                account: self.config.account,
            })
    }

    /// The projection's intent state.
    fn intent_state(&self, intent: IntentId) -> Result<IntentState, OmsError> {
        self.account_state()?
            .ledger
            .intents
            .get(&intent)
            .cloned()
            .ok_or(OmsError::UnknownIntent { intent })
    }

    /// The book an intent trades for, from its payload.
    fn intent_book(&self, intent: IntentId) -> Result<BookId, OmsError> {
        self.intents
            .get(&intent)
            .map(|payload| book_of(payload.bot_id))
            .ok_or(OmsError::UnknownIntent { intent })
    }

    /// The lifecycle of an intent, as the projection holds it.
    fn intent_lifecycle(&self, intent: IntentId) -> Result<IntentLifecycle, OmsError> {
        let state = self.intent_state(intent)?;
        Ok(IntentLifecycle {
            phase: state.phase,
            order_id: state.order_id,
            created_at: state.created_at,
            expires_at: state.expires_at,
        })
    }

    /// The projection's order state.
    fn order_state(&self, order: OrderId) -> Result<ap_store::projection::OrderState, OmsError> {
        self.account_state()?
            .ledger
            .orders
            .get(&order)
            .cloned()
            .ok_or(OmsError::UnknownOrder { order })
    }

    /// The book `order` trades for.
    fn order_book(&self, order: OrderId) -> Result<BookId, OmsError> {
        Ok(self.order_state(order)?.book)
    }

    /// Every book of the account, in id order.
    fn books(&self) -> Result<Vec<BookId>, OmsError> {
        Ok(self.account_state()?.ledger.books.keys().copied().collect())
    }

    /// Open orders on `book`, in id order.
    fn open_orders_on(&self, book: BookId) -> Result<Vec<OrderId>, OmsError> {
        Ok(self
            .account_state()?
            .ledger
            .orders
            .iter()
            .filter(|(_, order)| order.book == book && order.phase.is_open())
            .map(|(order_id, _)| *order_id)
            .collect())
    }

    /// Open positions on `book`, in symbol order.
    fn open_positions_on(&self, book: BookId) -> Result<Vec<(String, Qty)>, OmsError> {
        let account = self.account_state()?;
        Ok(account
            .ledger
            .books
            .get(&book)
            .map(|state| {
                state
                    .positions
                    .iter()
                    .map(|(symbol, position)| (symbol.clone(), position.qty))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The latest mark for `symbol`, or an error: a flatten never invents a
    /// price.
    fn mark_price(&self, symbol: &str) -> Result<Price, OmsError> {
        self.account_state()?
            .marks
            .get(symbol)
            .map(|mark| mark.price)
            .ok_or_else(|| OmsError::MissingMark {
                symbol: symbol.to_owned(),
            })
    }

    /// Builds the per-epoch index from the log: intent payloads, order
    /// payloads, client order ids and the last accrual instants.
    fn rebuild_indexes(&mut self, epoch: Epoch) -> Result<(), OmsError> {
        let mut from = 1_u64;
        loop {
            let page = self.store.read_range(from, 1024)?;
            if page.is_empty() {
                break;
            }
            let last = page.last().map_or(from, |stored| stored.seq);
            let count = page.len();
            for stored in &page {
                if stored.entry.epoch != epoch {
                    continue;
                }
                match &stored.entry.event {
                    LedgerEvent::IntentCreated { book, intent } => {
                        self.intents.insert(intent.id, (**intent).clone());
                        let fingerprint = IntentFingerprint::of(*book, intent);
                        self.client_order_ids.register(
                            &intent.client_order_id,
                            fingerprint,
                            intent.id,
                        )?;
                    }
                    LedgerEvent::OrderSubmitted { order, .. } => {
                        self.orders.insert(order.id, (**order).clone());
                    }
                    LedgerEvent::FundingAccrued { book, symbol, .. } => {
                        // The entry's `at` is the settle instant, which may sit
                        // after the boundary it settled. `accrue_one` reduces
                        // it to its boundary index, so a restart cannot charge
                        // an already settled boundary again.
                        self.last_funding
                            .insert((*book, symbol.clone()), stored.entry.at);
                    }
                    LedgerEvent::BorrowCharged { book, symbol, .. } => {
                        self.last_borrow
                            .insert((*book, symbol.clone()), stored.entry.at);
                    }
                    _ => {}
                }
            }
            from = last.checked_add(1).ok_or(OmsError::Overflow {
                what: "rebuild cursor",
            })?;
            if count < 1024 {
                break;
            }
        }
        Ok(())
    }

    /// A fresh intent identifier.
    fn new_intent_id(&mut self, now: Timestamp) -> Result<IntentId, OmsError> {
        let random = self.next_random()?;
        IntentId::from_timestamp(now, random).map_err(|_| OmsError::Overflow {
            what: "intent identifier",
        })
    }

    /// A fresh order identifier.
    fn new_order_id(&mut self, now: Timestamp) -> Result<OrderId, OmsError> {
        let random = self.next_random()?;
        OrderId::from_timestamp(now, random).map_err(|_| OmsError::Overflow {
            what: "order identifier",
        })
    }

    /// A fresh fill identifier.
    fn new_fill_id(&mut self, at: Timestamp) -> Result<FillId, OmsError> {
        let random = self.next_random()?;
        FillId::from_timestamp(at, random).map_err(|_| OmsError::Overflow {
            what: "fill identifier",
        })
    }

    /// A fresh client order id for a service-generated order.
    fn fresh_client_id(&mut self, prefix: &str) -> Result<String, OmsError> {
        Ok(format!("{prefix}-{}", self.next_random()?))
    }

    /// The next random component of an identifier.
    fn next_random(&mut self) -> Result<u128, OmsError> {
        let random = self.next_id;
        self.next_id = random.checked_add(1).ok_or(OmsError::Overflow {
            what: "identifier counter",
        })?;
        Ok(random)
    }
}

/// Refuses an order the effective kill-switch level forbids before any intent
/// is written.
fn check_kill_switch(policy: &RiskPolicy, reduce_only: bool) -> Result<(), OmsError> {
    match policy.kill_switch_level {
        Some(KillSwitchLevel::Disconnect) => Err(OmsError::KillSwitch {
            level: KillSwitchLevel::Disconnect,
            detail: "every order is refused, including a strictly reducing close".to_owned(),
        }),
        Some(level @ (KillSwitchLevel::HaltNew | KillSwitchLevel::Flatten)) if !reduce_only => {
            Err(OmsError::KillSwitch {
                level,
                detail: "new risk is blocked; only a reduce-only order passes".to_owned(),
            })
        }
        _ => Ok(()),
    }
}

/// Whether an event changes the account rather than one book. A bot may not
/// emit one (audit M3).
const fn is_account_level(event: &LedgerEvent) -> bool {
    matches!(
        event,
        LedgerEvent::AccountOpened { .. }
            | LedgerEvent::PaperAccountReset { .. }
            | LedgerEvent::DayRolled { .. }
            | LedgerEvent::RiskPolicySet { .. }
            | LedgerEvent::KillSwitchSet { .. }
            | LedgerEvent::BudgetSet { .. }
            | LedgerEvent::MarkUpdated { .. }
    )
}

/// Enforces the actor and book rules for one event.
fn enforce_actor(
    actor: Actor,
    book: BookId,
    event: &LedgerEvent,
    operation: &'static str,
) -> Result<(), OmsError> {
    if let Actor::Bot(bot) = actor {
        if is_account_level(event) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                operation,
                "account-level events are operator/system only",
            ));
        }
        if book != BookId::Bot(bot) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                operation,
                "a bot may act only on its own book",
            ));
        }
    }
    if needs_approval(actor)
        && !matches!(
            event,
            LedgerEvent::IntentCreated { .. } | LedgerEvent::IntentRejected { .. }
        )
    {
        return Err(OmsError::actor_not_allowed(
            actor,
            book,
            operation,
            PROPOSE_ONLY_REASON,
        ));
    }
    Ok(())
}

/// Refuses a bot acting on a book it does not own, and an agent, MCP client or
/// plugin acting on anything but a proposal (B-57, D-056).
fn check_actor_book(actor: Actor, book: BookId, operation: &'static str) -> Result<(), OmsError> {
    if let Actor::Bot(bot) = actor
        && book != BookId::Bot(bot)
    {
        return Err(OmsError::actor_not_allowed(
            actor,
            book,
            operation,
            "a bot may act only on its own book",
        ));
    }
    if needs_approval(actor) && operation != "preview" {
        return Err(OmsError::actor_not_allowed(
            actor,
            book,
            operation,
            PROPOSE_ONLY_REASON,
        ));
    }
    Ok(())
}

/// Why an agent, MCP client or plugin may only propose (B-57, D-056).
const PROPOSE_ONLY_REASON: &str =
    "an agent, MCP client or plugin may only propose an intent; an operator approves it (D-056)";

/// True for the actors that may propose an intent but not write a book: agents,
/// MCP clients and plugins. Their intents wait for an operator's approval (D-056).
const fn needs_approval(actor: Actor) -> bool {
    matches!(actor, Actor::Agent(_) | Actor::Mcp(_) | Actor::Plugin(_))
}

/// The idempotency fingerprint of a preview request.
///
/// It is built from the request alone, so a repeated preview can be recognised
/// before any quote, valuation or risk evaluation runs.
fn fingerprint_of(request: &PreviewRequest) -> IntentFingerprint {
    IntentFingerprint {
        book: request.book,
        symbol: request.symbol.clone(),
        side: request.side,
        order_type: request.order_type,
        time_in_force: request.time_force,
        qty: request.qty,
        limit_price: request.limit_price,
        stop_price: request.stop_price,
        take_profit_price: None,
        stop_loss_price: None,
        twap_slices: None,
        trailing_distance_bps: request.trailing.map(|trailing| trailing.distance_bps),
        gtd_expires_at: request.expires_at.map(truncate),
        reduce_only: request.reduce_only,
        mode: OperationalMode::Paper,
        bot_id: bot_of(request.book),
    }
}

/// The correlation an event belongs to: its intent or order id (D-049 (1)).
fn correlation_of(event: &LedgerEvent) -> Option<CorrelationId> {
    let ulid = match event {
        LedgerEvent::IntentCreated { intent, .. } => intent.id.as_ulid(),
        LedgerEvent::IntentApprovalRequested { intent_id }
        | LedgerEvent::IntentApproved { intent_id }
        | LedgerEvent::IntentConfirmed { intent_id, .. }
        | LedgerEvent::IntentRejected { intent_id, .. }
        | LedgerEvent::IntentExpired { intent_id } => intent_id.as_ulid(),
        LedgerEvent::OrderSubmitted { order, .. } => order.id.as_ulid(),
        LedgerEvent::OrderAccepted { order_id, .. }
        | LedgerEvent::OrderRejected { order_id, .. }
        | LedgerEvent::OrderCancelRequested { order_id, .. }
        | LedgerEvent::OrderCanceled { order_id }
        | LedgerEvent::OrderExpired { order_id }
        | LedgerEvent::FeeCharged { order_id, .. } => order_id.as_ulid(),
        LedgerEvent::OrderFilled { fill, .. } => fill.order_id.as_ulid(),
        _ => return None,
    };
    Some(CorrelationId::from_ulid(ulid))
}

/// Truncates an instant to whole milliseconds (B-49 (h)).
fn truncate(at: Timestamp) -> Timestamp {
    Timestamp::from_millisecond(at.as_millisecond()).unwrap_or(at)
}

/// The index of the interval boundary at or before `at_ms` on a grid of
/// `interval_ms` intervals measured from the Unix epoch.
///
/// `div_euclid` floors towards negative infinity, which is what a boundary
/// checkpoint needs: an instant one millisecond before the epoch belongs to the
/// interval that ended at the epoch, not the one after it. The caller checks
/// that `interval_ms` is positive.
fn boundary_index(at_ms: i64, interval_ms: i128) -> i128 {
    i128::from(at_ms).div_euclid(interval_ms)
}

/// The quote's price when it is strictly positive.
fn positive_price(quote: &MarketQuote) -> Option<Price> {
    quote.price.filter(Price::is_positive)
}

/// The price a proposed order is risked at: the most it can cost (P0-3).
///
/// A limit or stop-limit order can fill at its limit however far that is from
/// the mark, so it is risked at its limit — a buy can never pay more than its
/// limit. A sell is risked at `max(limit_price, quote_price)`: a sell limit
/// below the mark is marketable and opens at the mark, so the larger figure is
/// the exposure it creates. Every other order type is risked at the quote.
///
/// A limit-style order without a positive limit price is refused rather than
/// risked at the mark: falling back to the quote would understate the order's
/// worst case, which is exactly the hole this closes.
///
/// # Errors
///
/// [`OmsError::NoQuote`] when the quote has no positive price;
/// [`OmsError::InvalidOrder`] for a limit-style order with no positive limit
/// price.
fn risk_price(
    order_type: OrderType,
    limit_price: Option<Price>,
    side: OrderSide,
    quote: &MarketQuote,
) -> Result<Price, OmsError> {
    let quote_price = positive_price(quote).ok_or_else(|| OmsError::NoQuote {
        symbol: quote.symbol.clone(),
    })?;
    match order_type {
        OrderType::Limit | OrderType::StopLimit => {
            let limit = limit_price
                .filter(Price::is_positive)
                .ok_or_else(|| OmsError::InvalidOrder {
                    reason: format!(
                        "a {order_type:?} order must carry a positive limit price to be risked at its worst case, got {}",
                        limit_price.map_or_else(|| "no limit price".to_owned(), |price| price.to_string())
                    ),
                })?;
            // A buy can never pay more than its limit, so the limit is its worst
            // cost even when the mark is higher: a bid resting below the market
            // cannot fill at the mark, and charging it the mark would refuse
            // orders that can never spend that much. A sell is the other way
            // round: a sell limit below the mark is marketable and opens at the
            // mark, so the larger figure is the exposure it creates. `OrderSide`
            // is non-exhaustive, so anything not a buy takes the cautious arm.
            Ok(if side == OrderSide::Buy {
                limit
            } else {
                core::cmp::max(limit, quote_price)
            })
        }
        _ => Ok(quote_price),
    }
}

/// The quoted spread in basis points, when both sides are usable.
fn quote_spread_bps(quote: &MarketQuote) -> Option<f64> {
    let bid = quote.bid.filter(Price::is_positive)?;
    let ask = quote.ask.filter(Price::is_positive)?;
    if ask < bid {
        return None;
    }
    let mid = bid
        .amount()
        .checked_add(ask.amount())?
        .checked_div(Decimal::from(2))?;
    if mid <= Decimal::ZERO {
        return None;
    }
    let spread = ask.amount().checked_sub(bid.amount())?;
    spread
        .checked_mul(Decimal::from(10_000))?
        .checked_div(mid)?
        .to_f64()
}

/// `Math.sign` for a decimal: `-1`, `0` or `1`.
fn sign(value: Decimal) -> i8 {
    if value.is_zero() {
        0
    } else if value.is_sign_negative() {
        -1
    } else {
        1
    }
}

/// The book a bot id belongs to.
const fn book_of(bot_id: Option<BotId>) -> BookId {
    match bot_id {
        Some(bot) => BookId::Bot(bot),
        None => BookId::Manual,
    }
}

/// The bot id a book requires, or `None` for the manual book.
const fn bot_of(book: BookId) -> Option<BotId> {
    match book {
        BookId::Bot(bot) => Some(bot),
        // Manual, and any future book kind, carries no bot id; the projection
        // owns the authoritative rule for it.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{OmsError, quote_spread_bps, risk_price, truncate};
    use ap_core::enums::{OrderSide, OrderType};
    use ap_core::money::Price;
    use ap_core::types::MarketQuote;
    use jiff::{SignedDuration, Timestamp};
    use rust_decimal::Decimal;

    /// A BTC quote at `price` with a one-unit spread around it.
    fn quote_at(price: i64) -> MarketQuote {
        serde_json::from_value(serde_json::json!({
            "ask": price + 1, "assetClass": "CRYPTO", "bid": price - 1,
            "change24h": 0, "changePct24h": 0.0, "dataQualityScore": 99,
            "exchange": "Hyperliquid", "instrumentType": "PERPETUAL", "latencyMs": 1,
            "name": "BTC/USD", "prevClose": price, "price": price,
            "provider": "HYPERLIQUID", "receivedAt": 1_767_225_600_000_i64,
            "sessionState": "OPEN_24_7", "status": "LIVE", "symbol": "BTC/USD",
            "timestamp": 1_767_225_600_000_i64, "tradableInPaper": true
        }))
        .expect("quote")
    }

    fn price(amount: i64) -> Price {
        Price::new(Decimal::from(amount)).expect("price")
    }

    #[test]
    fn truncation_drops_sub_millisecond_digits() {
        let base = Timestamp::from_millisecond(1_767_225_600_123).expect("instant");
        let finer = base
            .checked_add(SignedDuration::from_nanos(999_999))
            .expect("instant");
        assert_eq!(truncate(finer).as_millisecond(), base.as_millisecond());
        assert_eq!(truncate(finer), base);
    }

    #[test]
    fn spread_uses_the_mid_price() {
        let quote = quote_at(100);
        let bps = quote_spread_bps(&quote).expect("spread");
        assert!((bps - 200.0).abs() < 1e-9, "got {bps}");
        let _ = Price::ZERO;
    }

    #[test]
    fn a_limit_order_is_risked_at_the_worst_price_it_can_transact_at() {
        let quote = quote_at(60_000);
        // A buy can never pay more than its limit. A bid resting below the mark
        // is still charged the limit: the mark is a price it cannot pay, and
        // charging it would refuse an order that can never spend that much.
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(100_000)),
                OrderSide::Buy,
                &quote
            )
            .expect("price"),
            price(100_000)
        );
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(50_000)),
                OrderSide::Buy,
                &quote
            )
            .expect("price"),
            price(50_000)
        );
        // A sell limit below the mark is marketable and opens at the mark, so
        // the larger figure is the exposure it creates; one above the mark can
        // only fill at its limit, which is larger still.
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(50_000)),
                OrderSide::Sell,
                &quote
            )
            .expect("price"),
            price(60_000)
        );
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(90_000)),
                OrderSide::Sell,
                &quote
            )
            .expect("price"),
            price(90_000)
        );
        // A stop-limit follows the same rule; every other type risks the mark.
        assert_eq!(
            risk_price(
                OrderType::StopLimit,
                Some(price(70_000)),
                OrderSide::Buy,
                &quote
            )
            .expect("price"),
            price(70_000)
        );
        assert_eq!(
            risk_price(OrderType::Market, None, OrderSide::Buy, &quote).expect("price"),
            price(60_000)
        );
    }

    #[test]
    fn a_limit_order_without_a_positive_limit_price_is_refused() {
        let quote = quote_at(60_000);
        for limit_price in [None, Some(Price::ZERO), Some(price(-1))] {
            let refused = risk_price(OrderType::Limit, limit_price, OrderSide::Buy, &quote);
            assert!(
                matches!(refused, Err(OmsError::InvalidOrder { .. })),
                "{refused:?}"
            );
        }
        assert!(matches!(
            risk_price(OrderType::StopLimit, None, OrderSide::Sell, &quote),
            Err(OmsError::InvalidOrder { .. })
        ));
    }
}
