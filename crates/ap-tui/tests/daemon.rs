//! What the screens claim about the account while a daemon answers, after it
//! stopped, and when it is too old to say everything (AP-012).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::{
    AlertView, BookResult, BotView, DaemonHealth, DaemonSnapshot, FillView, KillAnswer, OrderView,
    PositionView, RiskDay, RiskStatusResponse,
};
use ap_core::types::RiskPolicy;
use ap_tui::widgets::status::kill_switch_area;
use ap_tui::{
    Action, AppState, ColorCapability, Effect, Keymap, LayoutPreset, ResolveOptions, Theme,
    ThemeName, Viewport, WatchedLedger, Workspace, action_for_input_event, kill_confirm_action,
    reduce, render_plain, render_with_theme, resolve as resolve_theme,
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use jiff::{SignedDuration, Timestamp};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// The two reference terminal sizes.
const SIZES: [(u16, u16); 2] = [(80, 24), (200, 60)];

/// The bot that holds the position.
const TREND: &str = "01M9S7TZC2V2CCV57GX8MW8YAX";

fn noon() -> Timestamp {
    "2026-12-14T12:00:00Z".parse().unwrap()
}

fn ago(seconds: i64) -> i64 {
    noon().as_millisecond() - seconds * 1_000
}

fn bot(id: &str, name: &str, strategy: &str, state: &str) -> BotView {
    BotView {
        id: id.to_owned(),
        name: name.to_owned(),
        symbol: "BTC/USD".to_owned(),
        timeframe: "1m".to_owned(),
        strategy: strategy.to_owned(),
        qty: None,
        capital_usd: Some("5000".to_owned()),
        risk_pct: Some("1".to_owned()),
        stop_atr: "2".to_owned(),
        window_bars: 2_000,
        state: state.to_owned(),
        bars_seen: 43,
        last_bar_at: Some("2026-12-14T11:59:00Z".to_owned()),
        halt_reason: (state == "halted").then(|| "daily loss".to_owned()),
    }
}

fn order(id: &str, status: &str, side: &str, price: &str) -> OrderView {
    let price = Some(price.parse().unwrap());
    let filled = status == "FILLED";
    let qty = "0.0853".parse().unwrap();
    OrderView {
        order_id: id.to_owned(),
        book: format!("BOT:{TREND}"),
        symbol: "BTC/USD".to_owned(),
        side: side.to_owned(),
        kind: if filled { "MARKET" } else { "STOP" }.to_owned(),
        qty,
        filled_qty: if filled { qty } else { "0".parse().unwrap() },
        limit_price: None,
        stop_price: if filled { None } else { price },
        avg_fill_price: if filled { price } else { None },
        status: status.to_owned(),
        submitted_at: ago(600),
    }
}

/// A daemon with one open position, its stop, a closed trade and three bots.
fn daemon() -> DaemonSnapshot {
    let working = order("W1", "ACCEPTED", "SELL", "47100");
    DaemonSnapshot {
        read_at: noon(),
        health: DaemonHealth {
            pid: 19_480,
            started_at: Some(ago(30_000)),
            feed: Some("live on Hyperliquid (3 symbols)".to_owned()),
            history: None,
            last_pump_error: None,
            pump_errors: 0,
            pump_failing: false,
            alerts: Some(Vec::new()),
        },
        bots: Ok(vec![
            bot(TREND, "btc-trend", "ema_crossover", "running"),
            bot("01B", "btc-calm", "bollinger_reversion", "paused"),
            bot("01C", "btc-hurt", "macd_momentum", "halted"),
        ]),
        positions: Ok(vec![PositionView {
            book: format!("BOT:{TREND}"),
            symbol: "BTC/USD".to_owned(),
            side: "LONG".to_owned(),
            qty: "0.0853".parse().unwrap(),
            avg_entry: "47755.00".parse().unwrap(),
            mark: "47801.5".parse().unwrap(),
            mark_at: Some(ago(20)),
            unrealized_pnl: "3.96645".parse().unwrap(),
        }]),
        recent: Ok(vec![
            order("F1", "FILLED", "BUY", "47900"),
            order("F2", "FILLED", "SELL", "47809.4"),
            working.clone(),
        ]),
        working: Ok(vec![working]),
        fills: Ok(vec![FillView {
            order_id: "F2".to_owned(),
            qty: "0.0853".parse().unwrap(),
            realized_pnl: "-7.7304".parse().unwrap(),
        }]),
        risk: Ok(RiskStatusResponse {
            equity: "99954.98133881".parse().unwrap(),
            cash: "95881.48".parse().unwrap(),
            locked_margin: "4077.47".parse().unwrap(),
            unrealized_pnl: "3.96645".parse().unwrap(),
            gross_exposure: "4077.47".parse().unwrap(),
            day: Some(RiskDay {
                trading_day: "2026-12-14".to_owned(),
                timezone: "UTC".to_owned(),
                start_of_day_equity: "100000".parse().unwrap(),
                daily_pnl_pct: -0.045,
                drawdown_pct: 0.051,
            }),
            kill_switch: "off".to_owned(),
            // Not the built-in limits: those must never appear.
            policy: RiskPolicy {
                max_order_notional_usd: "5000".parse().unwrap(),
                max_daily_loss_pct: 2.0,
                ..RiskPolicy::default()
            },
            policy_source: "config".to_owned(),
            blackout_problem: None,
            books: vec![BookResult {
                book: format!("BOT:{TREND}"),
                net_pnl: "-41.0522".parse().unwrap(),
            }],
        }),
        kill_switch: Ok("off".to_owned()),
    }
}

/// A daemon from before `risk.status` and alerts.
fn older_daemon() -> DaemonSnapshot {
    let mut older = daemon();
    older.risk = Err("this daemon is from an older version".to_owned());
    older.health.alerts = None;
    older
}

/// A session at noon that watches a named ledger.
fn watching() -> AppState {
    let mut state = AppState::new();
    for action in [
        Action::WatchDaemon(WatchedLedger {
            path: "C:/runs/ledger.sqlite".into(),
            named: true,
        }),
        Action::SetMarketClock(noon()),
    ] {
        let _ = reduce(&mut state, action);
    }
    state
}

fn hears(state: &mut AppState, snapshot: DaemonSnapshot) {
    let _ = reduce(state, Action::DaemonHeard(Box::new(snapshot)));
}

fn connected() -> AppState {
    let mut state = watching();
    hears(&mut state, daemon());
    state
}

fn draw(state: &AppState, workspace: Workspace, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut state = state.clone();
    let _ = reduce(&mut state, Action::SelectWorkspace(workspace));
    state.set_viewport(Viewport::new(width, height));
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(false, ColorCapability::TrueColor),
    );
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render_with_theme(frame, &state, &theme))
        .unwrap();
    terminal
}

fn screen(state: &AppState, workspace: Workspace) -> String {
    let terminal = draw(state, workspace, 200, 60);
    let buffer = terminal.backend().buffer();
    let rows = (0..buffer.area.height).map(|y| {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
    });
    rows.collect::<Vec<_>>().join("\n")
}

fn assert_shows(state: &AppState, workspace: Workspace, facts: &[&str]) {
    let text = screen(state, workspace);
    for fact in facts {
        assert!(text.contains(fact), "{workspace:?} lacks {fact:?}:\n{text}");
    }
}

fn assert_hides(state: &AppState, workspace: Workspace, claims: &[&str]) {
    let text = screen(state, workspace);
    for claim in claims {
        assert!(
            !text.contains(claim),
            "{workspace:?} says {claim:?}:\n{text}"
        );
    }
}

#[test]
fn the_screens_of_a_connected_session() {
    let state = connected();
    for (name, workspace) in [
        ("execution", Workspace::Execution),
        ("intelligence", Workspace::Intelligence),
        ("governance", Workspace::Governance),
    ] {
        for (width, height) in SIZES {
            let terminal = draw(&state, workspace, width, height);
            insta::with_settings!(
                { snapshot_path => "../snapshots", prepend_module_to_snapshot => false },
                { insta::assert_snapshot!(
                    format!("daemon_{name}_{width}x{height}"),
                    terminal.backend()
                ); }
            );
        }
    }
}

#[test]
fn a_connected_session_shows_the_daemons_account() {
    let state = connected();
    assert_shows(
        &state,
        Workspace::Execution,
        &[
            "EQ $99,954.98",
            "OMS OK",
            "1/1",
            "ORDERS · 1 working",
            "ACCEPTED",
            // The closed trade and what it made, and which bot made it.
            "47809.4",
            "-$7.73",
            "btc-trend",
            "+$3.97",
            "Cash $95,881.48",
        ],
    );
    assert_shows(
        &state,
        Workspace::Governance,
        &[
            "Kill Switch     OFF",
            "at most $5,000.00",
            "stops at -2%",
            "set in the config",
            "running",
            "live on Hyperliquid (3 symbols)",
            "ledger.sqlite",
        ],
    );
    for workspace in Workspace::ALL {
        assert_hides(
            &state,
            workspace,
            &["Not connected", "$25,000", "unknown here"],
        );
    }
}

/// F03: the limits must not promise a check that nothing can make.
#[test]
fn a_blackout_window_without_a_calendar_is_not_called_a_working_limit() {
    let with = |problem: Option<&str>| {
        let mut snapshot = daemon();
        let risk = snapshot.risk.as_mut().unwrap();
        risk.policy.blackout_window_enabled = true;
        risk.blackout_problem = problem.map(str::to_owned);
        let mut state = watching();
        hears(&mut state, snapshot);
        state
    };
    let promise = "no new risk within 30 min of a scheduled event";
    assert_shows(&with(None), Workspace::Governance, &[promise]);
    let broken = with(Some("no economic calendar is configured"));
    assert_hides(&broken, Workspace::Governance, &[promise]);
    assert_shows(
        &broken,
        Workspace::Governance,
        &[
            "every order that adds risk is refused",
            "no economic calendar is configured",
        ],
    );
}

#[test]
fn bots_show_their_state_and_reach_the_strategy_filters() {
    let mut state = connected();
    assert_shows(
        &state,
        Workspace::Intelligence,
        &[
            "BOTS · 1 of 3 running",
            "-$41.05",
            "btc-hurt halted: daily loss",
            "$5,000",
            "11:59",
        ],
    );
    let _ = reduce(&mut state, Action::CycleStrategyFilter);
    let rows = ap_tui::widgets::strategy_table::view_rows(&state);
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["ema_crossover"], "ACTIVE");
    let _ = reduce(&mut state, Action::CycleStrategyFilter);
    let rows = ap_tui::widgets::strategy_table::view_rows(&state);
    assert_eq!(rows.len(), 2, "PAUSED holds the paused and the halted bot");
}

/// A bot keeps the reason of its last halt for good, also after somebody cleared it.
#[test]
fn a_bot_whose_halt_was_cleared_is_not_called_halted() {
    let mut state = watching();
    let mut cleared = daemon();
    for (bot, now) in cleared
        .bots
        .as_mut()
        .unwrap()
        .iter_mut()
        .zip(["running", "paused", "halted"])
    {
        bot.state = now.to_owned();
        bot.halt_reason = Some("daily loss".to_owned());
    }
    hears(&mut state, cleared);
    assert_shows(
        &state,
        Workspace::Intelligence,
        &["btc-hurt halted: daily loss"],
    );
    assert_hides(
        &state,
        Workspace::Intelligence,
        &["btc-trend halted", "btc-calm halted"],
    );
}

/// The same account, after the daemon stopped, hung, or went quiet.
#[test]
fn a_lost_daemon_never_passes_for_an_account_that_is_flat_or_current() {
    let mut stopped = connected();
    let _ = reduce(
        &mut stopped,
        Action::DaemonMissed("no daemon runs on this ledger".into()),
    );
    let mut silent = connected();
    let later = noon().checked_add(SignedDuration::from_secs(11)).unwrap();
    let _ = reduce(&mut silent, Action::SetMarketClock(later));

    for (state, why) in [
        (&stopped, "no daemon runs on this ledger"),
        (&silent, "nothing heard for 11 s"),
    ] {
        for (workspace, last) in [
            (Workspace::Execution, "47801.5"),
            (Workspace::Intelligence, "btc-trend"),
            (Workspace::Governance, "at most $5,000.00"),
        ] {
            assert_shows(
                state,
                workspace,
                &["DAEMON LOST at 12:00:00 UTC", why, last, "OMS LOST", "EQ —"],
            );
            let terminal = draw(state, workspace, 80, 24);
            let narrow = terminal.backend().to_string();
            assert!(narrow.contains("DAEMON LOST at 12:00:00"), "{narrow}");
            // The rail counts things now, and now is unknown.
            assert_hides(state, workspace, &["1/1", "OMS OK"]);
        }
        assert!(render_plain(state).contains("LAST KNOWN VALUES"), "{why}");
        let rows = ap_tui::widgets::strategy_table::view_rows(state);
        assert!(rows.iter().all(|row| row.status.label() == "IDLE"));
    }
    let last = stopped.toasts().visible().last().unwrap();
    assert!(last.message().contains("Daemon lost"), "{last:?}");

    let mut back = stopped;
    hears(&mut back, daemon());
    assert_hides(&back, Workspace::Execution, &["DAEMON LOST"]);
    let last = back.toasts().visible().last().unwrap();
    assert!(last.message().contains("Daemon is back"), "{last:?}");
}

/// The daemon keeps running while the app beside it is updated.
#[test]
fn what_an_older_daemon_cannot_say_is_unknown_and_not_a_default() {
    let mut state = watching();
    hears(&mut state, older_daemon());
    let option = "--store \"C:/runs/ledger.sqlite\"";
    assert_shows(
        &state,
        Workspace::Governance,
        &[
            "Kill Switch     OFF",
            "Alerts          unknown: this daemon is from an older version",
            "Limits          unknown: this daemon is from an older version",
            &format!("algopal risk show {option}"),
        ],
    );
    assert_hides(&state, Workspace::Governance, &["at most", "$25,000"]);
    assert_shows(
        &state,
        Workspace::Execution,
        &["Equity and cash unknown", "EQ —", "47801.5"],
    );
    assert_shows(
        &state,
        Workspace::Intelligence,
        &["btc-trend", "Net PnL unknown"],
    );
}

/// F05: a daemon from before the app had a key of its own is not read. What to do
/// about it is at the end of the reason, so the reason is shown in full. After a
/// daemon that did answer, a small screen keeps its room for the last values.
#[test]
fn the_reason_for_no_connection_is_not_cut_off() {
    let why = "the terminal app has no key for this daemon, so nothing was sent. If the daemon \
               is from an older version, stop it with the version that started it, then start it \
               with this one.";
    let (default, ops) = (LayoutPreset::Default, LayoutPreset::OpsMonitor);
    for (answered, layout, width, height) in [
        (false, default, 80, 24),
        (false, default, 120, 30),
        (false, default, 200, 60),
        (true, default, 120, 30),
        (true, default, 200, 60),
        (false, ops, 120, 30),
        (false, ops, 200, 60),
        (true, ops, 120, 30),
        (true, ops, 200, 60),
    ] {
        let mut state = if answered { connected() } else { watching() };
        let _ = reduce(&mut state, Action::ApplyLayoutPreset(layout));
        let _ = reduce(&mut state, Action::DaemonMissed(why.into()));
        let terminal = draw(&state, Workspace::Governance, width, height);
        let text = terminal.backend().to_string();
        let mut rest = text.as_str();
        for word in why.split(' ') {
            let at = rest.find(word).unwrap_or_else(|| {
                panic!("{word:?} is missing at {width}x{height}, {layout}:\n{text}")
            });
            rest = &rest[at + word.len()..];
        }
    }
}

#[test]
fn a_list_the_daemon_refused_is_not_an_empty_list() {
    let refused = || Err("ledger projection: no mark for BTC/USD".to_owned());
    let mut state = watching();
    hears(
        &mut state,
        DaemonSnapshot {
            positions: refused(),
            working: Err("busy".to_owned()),
            recent: Err("busy".to_owned()),
            bots: Err("busy".to_owned()),
            kill_switch: Err("busy".to_owned()),
            ..daemon()
        },
    );
    assert_shows(
        &state,
        Workspace::Execution,
        &[
            "Positions not read: ledger projection",
            "Orders not read: busy",
        ],
    );
    assert_hides(
        &state,
        Workspace::Execution,
        &["No open positions", "No orders yet", "0 working"],
    );
    assert_shows(&state, Workspace::Intelligence, &["Bots not read: busy"]);
    assert_shows(&state, Workspace::Governance, &["unknown: busy"]);
}

#[test]
fn an_empty_account_is_said_to_be_empty() {
    let mut state = watching();
    hears(
        &mut state,
        DaemonSnapshot {
            positions: Ok(Vec::new()),
            working: Ok(Vec::new()),
            recent: Ok(Vec::new()),
            fills: Ok(Vec::new()),
            bots: Ok(Vec::new()),
            ..daemon()
        },
    );
    assert_shows(
        &state,
        Workspace::Execution,
        &["No open positions.", "No orders yet.", "0/0"],
    );
    assert_shows(&state, Workspace::Intelligence, &["No bots."]);
}

#[test]
fn a_halt_in_the_daemon_is_on_every_screen() {
    let mut state = watching();
    let mut halted = older_daemon();
    halted.kill_switch = Ok("halt".to_owned());
    hears(&mut state, halted);
    for workspace in Workspace::ALL {
        assert_shows(&state, workspace, &["HALTED"]);
    }
    assert_shows(&state, Workspace::Governance, &["Kill Switch     HALT"]);

    // Once the daemon is gone nobody knows whether it is still set.
    let _ = reduce(&mut state, Action::DaemonMissed("gone".into()));
    assert_hides(&state, Workspace::Markets, &["HALTED"]);
}

#[test]
fn orders_the_policy_refuses_are_said_without_a_kill_switch() {
    let mut state = watching();
    let mut frozen = daemon();
    frozen.risk.as_mut().unwrap().policy.freeze_new_positions = true;
    hears(&mut state, frozen);
    assert_shows(
        &state,
        Workspace::Governance,
        &["Kill Switch     OFF", "Refused         new positions"],
    );
    assert_hides(&connected(), Workspace::Governance, &["Refused"]);
}

#[test]
fn a_failing_trading_loop_is_not_a_healthy_daemon() {
    let mut state = watching();
    let mut failing = daemon();
    failing.health.pump_failing = true;
    failing.health.last_pump_error = Some("database is locked".to_owned());
    failing.health.history = Some("btc-trend starts cold".to_owned());
    hears(&mut state, failing);
    assert_shows(
        &state,
        Workspace::Governance,
        &[
            "OMS FAILING",
            "FAILING: database is locked",
            "btc-trend starts cold",
        ],
    );
}

fn alert(id: &str, critical: bool, title: &str, message: &str) -> AlertView {
    AlertView {
        id: id.to_owned(),
        critical,
        title: title.to_owned(),
        message: message.to_owned(),
        since: ago(90),
    }
}

#[test]
fn an_alert_of_the_daemon_is_seen_once_and_listed_until_it_ends() {
    let mut state = connected();
    assert_hides(&state, Workspace::Governance, &["ALERT"]);

    let mut close = daemon();
    let text = "today's loss is 1.65% and the limit 2%; at the limit, orders that add risk are \
                refused";
    close.health.alerts = Some(vec![alert(
        "daily_loss",
        false,
        "Daily loss near its limit",
        text,
    )]);
    hears(&mut state, close.clone());
    let toasts = |state: &AppState| state.toasts().visible().len();
    assert_eq!(toasts(&state), 1);
    let last = state
        .toasts()
        .visible()
        .last()
        .unwrap()
        .message()
        .to_owned();
    assert!(
        last.contains("Daily loss near its limit: today's"),
        "{last}"
    );
    // The next look, a second later, brings the same alert.
    hears(&mut state, close.clone());
    assert_eq!(toasts(&state), 1);
    for (width, height) in SIZES {
        let shown = draw(&state, Workspace::Governance, width, height);
        let shown = shown.backend().to_string();
        assert!(shown.contains("ALERT"), "{width}x{height}:\n{shown}");
    }
    assert_shows(
        &state,
        Workspace::Governance,
        &[
            "Daily loss near its limit",
            "1.65% and the limit 2%",
            "since 11:58 UTC",
        ],
    );

    // All of it can be read on the smallest screen.
    let shown = draw(&state, Workspace::Governance, 80, 24);
    insta::with_settings!(
        { snapshot_path => "../snapshots", prepend_module_to_snapshot => false },
        { insta::assert_snapshot!("daemon_alert_80x24", shown.backend()); }
    );

    // Worse is news, and so is another one.
    let mut reached = close;
    reached.health.alerts = Some(vec![
        alert("daily_loss", true, "Daily loss limit reached", "2.1%"),
        alert("feed", true, "Market feed down", "no prices"),
    ]);
    hears(&mut state, reached);
    assert_eq!(toasts(&state), 2, "two at once are one message");
    let last = state
        .toasts()
        .visible()
        .last()
        .unwrap()
        .message()
        .to_owned();
    assert!(
        last.contains("Daily loss limit reached") && last.contains("1 more"),
        "{last}"
    );

    hears(&mut state, daemon());
    assert_hides(&state, Workspace::Governance, &["ALERT"]);
}

#[test]
fn alerts_are_counted_where_they_are_listed() {
    let mut state = connected();
    let mut two = daemon();
    two.health.alerts = Some(vec![
        alert("bot:1", true, "Bot halted", "one"),
        alert("bot:2", true, "Bot halted", "two"),
    ]);
    hears(&mut state, two);
    assert_eq!(state.chrome().counts.alerts, Some(2));
    // Nobody knows them any more once the daemon is gone.
    let _ = reduce(&mut state, Action::DaemonMissed("gone".into()));
    assert_eq!(state.chrome().counts.alerts, None);
    assert_shows(&state, Workspace::Governance, &["ALERT", "Bot halted"]);
}

/// Without a daemon there is nothing to stop. Whoever presses the button must
/// learn that at once, with a command that stops this account and not another.
#[test]
fn the_kill_control_without_a_daemon_names_the_command_for_its_ledger() {
    let mut state = watching();
    assert!(reduce(&mut state, Action::KillSwitchRequested).is_empty());
    assert!(!state.kill_confirm_visible());
    let last = state.toasts().visible().last().unwrap();
    for part in [
        "STOPPED NOTHING",
        "algopal kill halt --store \"C:/runs/ledger.sqlite\"",
        "not connected",
    ] {
        assert!(last.message().contains(part), "{last:?}");
    }
}

#[test]
fn a_long_ledger_path_in_the_kill_box_wraps_instead_of_being_elided() {
    let path = "C:/Users/samue/.algopal-audit-20261213/agents/tui/soak/ledger.sqlite";
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::WatchDaemon(WatchedLedger {
            path: path.into(),
            named: true,
        }),
    );
    let _ = reduce(&mut state, Action::SetMarketClock(noon()));
    hears(&mut state, daemon());
    let _ = reduce(&mut state, Action::KillSwitchRequested);
    assert!(state.kill_confirm_visible(), "a confirmation opens");

    let terminal = draw(&state, Workspace::Governance, 80, 24);
    let buffer = terminal.backend().buffer();
    let text = (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("STOP TRADING"), "box missing:\n{text}");
    // Read the popup's interior, between its double-line side borders.
    let inside: String = text
        .lines()
        .filter(|line| line.contains('║'))
        .map(|line| {
            let chars: Vec<char> = line.chars().collect();
            let start = chars
                .iter()
                .position(|character| *character == '║')
                .expect("left border")
                + 1;
            let end = chars
                .iter()
                .rposition(|character| *character == '║')
                .expect("right border");
            chars[start..end].iter().collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let flat: String = inside.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        flat.contains("soak/ledger.sqlite"),
        "the ledger path's tail was elided:\n{inside}"
    );
    assert!(
        text.contains("Type HALT and press Enter"),
        "the confirmation row must stay inside the grown box:\n{text}"
    );
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Presses `code` with the kill confirmation open, as the shell routes it.
fn press(state: &mut AppState, code: KeyCode) -> Vec<Effect> {
    kill_confirm_action(key(code)).map_or_else(Vec::new, |action| reduce(state, action))
}

fn type_word(state: &mut AppState, word: &str) -> Vec<Effect> {
    word.chars()
        .flat_map(|letter| press(state, KeyCode::Char(letter)))
        .collect()
}

/// D-112: the control stops trading only once HALT is typed and Enter pressed.
/// No stray key, no key held down, and no key meant for the screen behind the
/// box gets there.
#[test]
fn the_kill_control_stops_trading_only_once_halt_is_typed() {
    let mut state = connected();
    assert!(reduce(&mut state, Action::KillSwitchRequested).is_empty());
    assert!(state.kill_confirm_visible(), "a confirmation opens");
    assert_shows(
        &state,
        Workspace::Governance,
        &[
            "STOP TRADING",
            "Type HALT and press Enter",
            "C:/runs/ledger.sqlite",
        ],
    );

    // Enter alone, a quit key, workspace keys and a held-down H send nothing.
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert_eq!(
        kill_confirm_action(key(KeyCode::Char('q'))),
        Some(Action::KillConfirmInput('q')),
        "q types into the box and does not quit"
    );
    assert!(type_word(&mut state, "qe").is_empty());
    assert!(state.is_running());
    assert!(press(&mut state, KeyCode::Backspace).is_empty());
    assert!(press(&mut state, KeyCode::Backspace).is_empty());
    assert!(type_word(&mut state, "hhhhhhhhhhhh").is_empty());
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(
        state.kill_confirm_visible(),
        "a wrong word keeps the box open"
    );
    for _ in 0..12 {
        let _ = press(&mut state, KeyCode::Backspace);
    }

    assert!(type_word(&mut state, "halt").is_empty());
    let effects = press(&mut state, KeyCode::Enter);
    assert_eq!(
        effects,
        vec![Effect::HaltTrading("C:/runs/ledger.sqlite".into())]
    );
    assert!(!state.kill_confirm_visible());
    assert!(state.kill().sending());
    assert!(
        !state.chrome().halted,
        "the app shows a halt only when the daemon reports one"
    );

    // While the stop is on its way, another press sends nothing more.
    assert!(reduce(&mut state, Action::KillSwitchRequested).is_empty());
    assert!(!state.kill_confirm_visible());
}

/// D-112 only exercised the keyboard path. A real crossterm mouse click on
/// the drawn `[KILL]` label must reach the same confirmation box.
#[test]
fn kill_mouse_click_on_the_status_button_opens_the_confirmation_box() {
    let mut state = connected();
    state.set_viewport(Viewport::new(120, 36));
    let regions = state.frame_regions();
    let area = kill_switch_area(regions.status).expect("kill button is drawn at 120x36");
    let terminal = draw(&state, Workspace::Governance, 120, 36);
    let buffer = terminal.backend().buffer();
    let label: String = (area.x..area.x + area.width)
        .map(|x| buffer[(x, area.y)].symbol())
        .collect();
    assert_eq!(
        label.trim(),
        "[KILL]",
        "the mouse hit area must match the drawn button label"
    );

    let column = area.x + 2;
    let click = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });
    let action = action_for_input_event(&click, &Keymap::default())
        .expect("a left mouse down maps to an action");
    assert!(
        matches!(action, Action::MouseDown { column: c, row } if c == column && row == area.y),
        "unexpected action for the click: {action:?}"
    );
    assert!(
        reduce(&mut state, action).is_empty(),
        "a click alone must not halt trading"
    );
    assert!(
        state.kill_confirm_visible(),
        "clicking [KILL] opens the D-112 confirmation box"
    );
    assert!(!state.kill().sending());

    assert!(type_word(&mut state, "halt").is_empty());
    let effects = press(&mut state, KeyCode::Enter);
    assert_eq!(
        effects,
        vec![Effect::HaltTrading("C:/runs/ledger.sqlite".into())]
    );
    assert!(!state.kill_confirm_visible());
    assert!(state.kill().sending());
}

#[test]
fn escape_cancels_the_kill_control_and_says_nothing_stopped() {
    let mut state = connected();
    let _ = reduce(&mut state, Action::KillSwitchRequested);
    assert!(type_word(&mut state, "hal").is_empty());
    assert!(press(&mut state, KeyCode::Esc).is_empty());
    assert!(!state.kill_confirm_visible());
    assert!(!state.kill().sending());
    let last = state.toasts().visible().last().unwrap();
    assert!(last.message().contains("NOTHING STOPPED"), "{last:?}");
}

/// D-112: what became of a stop is said in the daemon's words, never assumed:
/// set, refused, not reached, or unknown because nobody answered.
#[test]
fn the_answer_to_a_stop_is_what_the_daemon_said() {
    let cases = [
        (
            KillAnswer::Set {
                level: "halt".into(),
                seq: Some(7),
            },
            ["KILL SWITCH HALT", "set by the daemon", "kill off --store"],
        ),
        (
            KillAnswer::Refused("the ledger is locked".into()),
            ["NOT STOPPED", "the ledger is locked", "kill halt --store"],
        ),
        (
            KillAnswer::Unreachable("no daemon runs on this ledger".into()),
            ["NOT STOPPED", "no daemon runs", "kill halt --store"],
        ),
        (
            KillAnswer::Unknown("no answer within 5 s".into()),
            ["UNKNOWN", "no answer within 5 s", "kill status --store"],
        ),
    ];
    for (answer, words) in cases {
        let mut state = connected();
        let _ = reduce(&mut state, Action::KillSwitchRequested);
        let _ = type_word(&mut state, "HALT");
        assert_eq!(press(&mut state, KeyCode::Enter).len(), 1);
        let _ = reduce(&mut state, Action::KillSwitchAnswered(answer));
        assert!(!state.kill().sending());
        assert!(!state.chrome().halted, "only the daemon's looks set it");
        let last = state.toasts().visible().last().unwrap();
        for word in words {
            assert!(last.message().contains(word), "{word}: {last:?}");
        }
    }
}

#[test]
fn a_session_whose_ledger_has_no_daemon_says_where_it_looked() {
    let mut state = watching();
    let _ = reduce(
        &mut state,
        Action::DaemonMissed("no daemon runs on this ledger".into()),
    );
    assert_shows(
        &state,
        Workspace::Governance,
        &[
            "Not connected to the daemon",
            "no daemon runs on this ledger",
            "ledger.sqlite",
        ],
    );
    assert!(state.toasts().is_empty(), "nothing was lost");
}

/// Long names and other people's text must not break a row.
#[test]
fn a_connected_frame_is_seven_bit_in_ascii_mode_and_scrolls() {
    let mut state = connected();
    let mut many = daemon();
    let positions = many.positions.as_mut().unwrap();
    let first = positions[0].clone();
    for index in 0..80 {
        let mut next = first.clone();
        next.symbol = format!("S{index:02}/USD");
        next.book = "BOT:\u{1b}[2Junknown".to_owned();
        positions.push(next);
    }
    hears(&mut state, many);
    let _ = reduce(&mut state, Action::SetAscii(true));
    for workspace in Workspace::ALL {
        assert!(screen(&state, workspace).is_ascii(), "{workspace:?}");
    }

    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Execution));
    let _ = reduce(&mut state, Action::FocusPaneNamed("Positions".to_owned()));
    assert_hides(&state, Workspace::Execution, &["S79/USD"]);
    let _ = reduce(&mut state, Action::ScrollFocused(70));
    assert_shows(&state, Workspace::Execution, &["S79/USD"]);
}
