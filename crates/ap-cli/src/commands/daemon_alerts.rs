//! What a running daemon tells its owner without being asked.
//!
//! The daemon looks at itself once a second. [`halted_bots`], [`limits`],
//! [`blackout`] and [`trouble`] turn what it sees into [`Condition`]s, and
//! [`Alerts`] decides which of them are alerts: a condition has to hold for its
//! patience, is told once, is told again when it gets worse, and is dropped when it
//! ends. The active ones are in the health reply, so `daemon status` and the app
//! show them, and each one is in the log.
//!
//! A look never waits for a lock of the trading loop. A loop that hangs while it
//! holds the ledger is the case that needs an alert most, so what cannot be read
//! keeps the alerts it has.
//!
//! The daemon cannot tell that it died, or that the computer did. That is what
//! [`super::daemon_check`] is for.

use std::collections::BTreeMap;

use ap_api::{AlertView, RiskStatusResponse};
use ap_core::BotId;
use ap_engine::{BotState, Engine};
use jiff::{SignedDuration, Timestamp};

use super::daemon_health::Health;
use super::desktop::Message;
use super::timeframe_name;

/// Looks in a row, one second apart, that a failing trading loop gets to recover.
const LOOP_FAILING: u32 = 10;

/// The same for a loop that does not run. One tick may wait a while for the disk.
const LOOP_STOPPED: u32 = 30;

/// The same for a feed without prices. It reconnects by itself within seconds.
const FEED_DOWN: u32 = 60;

/// The same for bots without their earlier bars. Loading them is tried twice a
/// minute.
const HISTORY_MISSING: u32 = 120;

/// The same for the file of the price alerts. A command that changes a rule can
/// hold it for a moment.
const PRICE_ALERTS_STUCK: u32 = 10;

/// How long an open connection may bring nothing before it counts as silent.
const SILENCE: SignedDuration = SignedDuration::from_secs(60);

/// How long a fault that the daemon got over is still worth an alert.
const FAULT_SHOWN: SignedDuration = SignedDuration::from_mins(5);

/// How long the same alert is not told again when it ends and comes back.
const REST: SignedDuration = SignedDuration::from_mins(30);

/// What an alert is about. One alert can be active about each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Topic {
    /// One bot.
    Bot(BotId),
    /// The trading loop, when it does not work.
    Loop,
    /// The trading loop, when it got over a fault.
    Fault,
    /// The market feed.
    Feed,
    /// Bars that bots lack.
    History,
    /// The daily loss limit.
    DailyLoss,
    /// The drawdown limit.
    Drawdown,
    /// The blackout window, when no calendar can check it.
    Blackout,
    /// The bot list, when it cannot be saved.
    BotList,
    /// The price alerts, when their file cannot be used.
    PriceAlerts,
}

impl Topic {
    fn id(self) -> String {
        match self {
            Self::Bot(bot) => format!("bot:{bot}"),
            Self::Loop => "loop".to_owned(),
            Self::Fault => "fault".to_owned(),
            Self::Feed => "feed".to_owned(),
            Self::History => "history".to_owned(),
            Self::DailyLoss => "daily_loss".to_owned(),
            Self::Drawdown => "drawdown".to_owned(),
            Self::Blackout => "blackout".to_owned(),
            Self::BotList => "bot_list".to_owned(),
            Self::PriceAlerts => "price_alerts".to_owned(),
        }
    }

    /// How long the same alert is not told again. A bot only halts again after
    /// somebody cleared its halt, so that is always news.
    const fn rest(self) -> SignedDuration {
        match self {
            Self::Bot(_) => SignedDuration::ZERO,
            _ => REST,
        }
    }
}

/// Something that is not as it should be at this moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Condition {
    pub(super) topic: Topic,
    /// Whether trading is affected now.
    pub(super) critical: bool,
    /// Looks in a row before it is an alert.
    pub(super) patience: u32,
    pub(super) title: &'static str,
    pub(super) message: String,
}

/// One look of the daemon at itself.
#[derive(Debug, Default)]
pub(super) struct Look {
    /// Everything that was found.
    pub(super) found: Vec<Condition>,
    /// Whether the bots could be read.
    pub(super) bots_seen: bool,
    /// Whether the account could be read.
    pub(super) account_seen: bool,
}

impl Look {
    /// Whether the absence of a condition on `topic` means that it ended.
    const fn covers(&self, topic: Topic) -> bool {
        match topic {
            Topic::Bot(_) => self.bots_seen,
            Topic::DailyLoss | Topic::Drawdown | Topic::Blackout => self.account_seen,
            Topic::Loop
            | Topic::Fault
            | Topic::Feed
            | Topic::History
            | Topic::BotList
            | Topic::PriceAlerts => true,
        }
    }
}

/// What changed with one look.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct News {
    /// Alerts to tell the owner now.
    pub(super) told: Vec<AlertView>,
    /// Alerts that were active and ended.
    pub(super) ended: Vec<AlertView>,
}

/// The alerts of one daemon.
#[derive(Debug, Default)]
pub(super) struct Alerts {
    watched: BTreeMap<Topic, Watched>,
    /// When each topic was last told, and whether it was critical then.
    told: BTreeMap<Topic, (bool, Timestamp)>,
    /// Ticks the trading loop had finished at the last look.
    ticks: Option<u64>,
}

/// A condition that held at the last look.
#[derive(Debug)]
struct Watched {
    condition: Condition,
    looks: u32,
    since: Timestamp,
    /// It has held for its patience.
    active: bool,
    /// It has been told since it began.
    told: bool,
}

impl Alerts {
    /// Whether the trading loop finished no tick since the last look.
    pub(super) fn stands_still(&mut self, ticks: u64) -> bool {
        self.ticks.replace(ticks) == Some(ticks)
    }

    /// Takes one look into account.
    pub(super) fn look(&mut self, look: Look, now: Timestamp) -> News {
        let mut news = News::default();
        self.watched.retain(|topic, watched| {
            let goes_on = !look.covers(*topic) || look.found.iter().any(|it| it.topic == *topic);
            if !goes_on && watched.active {
                news.ended.push(watched.view());
            }
            goes_on
        });
        for condition in look.found {
            let topic = condition.topic;
            let watched = self.watched.entry(topic).or_insert_with(|| Watched {
                condition: condition.clone(),
                looks: 0,
                since: now,
                active: false,
                told: false,
            });
            watched.condition = condition;
            watched.looks = watched.looks.saturating_add(1);
            watched.active |= watched.looks >= watched.condition.patience;
            if !watched.active {
                continue;
            }
            let critical = watched.condition.critical;
            let due = match self.told.get(&topic) {
                None => true,
                Some((was_critical, at)) => {
                    let rested = now.duration_since(*at) >= topic.rest();
                    (critical && !was_critical) || (!watched.told && rested)
                }
            };
            if due {
                watched.told = true;
                self.told.insert(topic, (critical, now));
                news.told.push(watched.view());
            }
        }
        news
    }

    /// What needs a person now, the most urgent first.
    pub(super) fn active(&self) -> Vec<AlertView> {
        let active = self.watched.values().filter(|watched| watched.active);
        let mut views: Vec<AlertView> = active.map(Watched::view).collect();
        views.sort_by_key(|alert| (!alert.critical, alert.since));
        views
    }
}

impl Watched {
    fn view(&self) -> AlertView {
        AlertView {
            id: self.condition.topic.id(),
            critical: self.condition.critical,
            title: self.condition.title.to_owned(),
            message: self.condition.message.clone(),
            since: self.since.as_millisecond(),
        }
    }
}

/// One notification for everything that was told at once, if anything was.
pub(super) fn message(told: &[AlertView], ledger: &str) -> Option<Message> {
    let (title, text) = match told {
        [] => return None,
        [alert] => (alert.title.clone(), alert.message.clone()),
        several => {
            let lines: Vec<String> = several
                .iter()
                .map(|alert| format!("{}: {}", alert.title, alert.message))
                .collect();
            (format!("{} alerts", several.len()), lines.join("\n"))
        }
    };
    Some(Message {
        title,
        text,
        ledger: ledger.to_owned(),
    })
}

/// The bots that halted and wait for somebody.
pub(super) fn halted_bots(engine: &Engine) -> Vec<Condition> {
    engine
        .list()
        .into_iter()
        // A bot keeps its reason after the halt is cleared; only the state counts.
        .filter(|bot| bot.state() == BotState::Halted)
        .map(|bot| {
            let spec = bot.spec();
            Condition {
                topic: Topic::Bot(spec.id),
                critical: true,
                patience: 1,
                title: "Bot halted",
                message: format!(
                    "{} ({} {}) trades no more until its halt is cleared: {}",
                    spec.name,
                    spec.symbol,
                    timeframe_name(spec.timeframe),
                    bot.halt_reason().unwrap_or("no reason was given")
                ),
            }
        })
        .collect()
}

/// Loss limits that are reached, or used up by at least `warning_pct` percent.
pub(super) fn limits(risk: &RiskStatusResponse, warning_pct: f64) -> Vec<Condition> {
    let Some(day) = &risk.day else {
        return Vec::new();
    };
    let policy = &risk.policy;
    [
        (
            Topic::DailyLoss,
            ["Daily loss near its limit", "Daily loss limit reached"],
            "today's loss",
            -day.daily_pnl_pct,
            policy.max_daily_loss_pct,
        ),
        (
            Topic::Drawdown,
            ["Drawdown near its limit", "Drawdown limit reached"],
            "the fall from the account's highest value",
            day.drawdown_pct,
            policy.max_account_drawdown_pct,
        ),
    ]
    .into_iter()
    .filter(|(_, _, _, loss, limit)| *loss > 0.0 && *loss >= limit * warning_pct / 100.0)
    .map(|(topic, [near, reached], what, loss, limit)| {
        // Where the order service starts to refuse, see `ap_risk::eval`.
        let critical = loss >= limit;
        let effect = if critical {
            "orders that add risk are refused while it stays there"
        } else {
            "at the limit, orders that add risk are refused"
        };
        Condition {
            topic,
            critical,
            patience: 1,
            title: if critical { reached } else { near },
            message: format!("{what} is {loss:.2}% and the limit {limit}%; {effect}"),
        }
    })
    .collect()
}

/// A blackout window that no calendar can check, see `ap_oms::BlackoutSource`.
pub(super) fn blackout(risk: &RiskStatusResponse) -> Option<Condition> {
    let problem = risk.blackout_problem.as_ref()?;
    Some(Condition {
        topic: Topic::Blackout,
        critical: true,
        patience: 1,
        title: "News blackout without a calendar",
        message: format!(
            "every order that adds risk is refused, orders that close a position pass: {problem}. \
             Stop the daemon and run `algopal risk set blackout_window_enabled=false` to trade \
             without the blackout"
        ),
    })
}

/// What is wrong with the trading loop, the market feed, the bot list on disk and
/// the price alerts.
/// `stands_still` is the answer of [`Alerts::stands_still`], and `heard` is when
/// the feed last brought anything.
pub(super) fn trouble(
    health: &Health,
    stands_still: bool,
    heard: Timestamp,
    now: Timestamp,
) -> Vec<Condition> {
    let mut found = Vec::new();
    let mut add = |topic, critical, patience, title, message| {
        found.push(Condition {
            topic,
            critical,
            patience,
            title,
            message,
        });
    };

    let fault = health.last_fault.as_ref();
    if stands_still {
        let message = "the daemon answers, but its trading loop has stopped: it places no orders \
                       and records no fills. Restart the daemon if this does not end";
        let title = "Trading loop stopped";
        add(Topic::Loop, true, LOOP_STOPPED, title, message.to_owned());
    } else if health.failing {
        let reason = fault.map_or("no reason was given", |fault| fault.message.as_str());
        let title = "Trading loop failing";
        add(Topic::Loop, true, LOOP_FAILING, title, reason.to_owned());
    } else if let Some(fault) = fault
        && now.duration_since(fault.at) < FAULT_SHOWN
    {
        let message = format!("the daemon went on after it: {}", fault.message);
        add(Topic::Fault, false, 1, "Fault in the daemon", message);
    }

    match &health.feed {
        Some(feed) if !feed.starts_with("live") => {
            let reason = health.feed_problem.as_ref().unwrap_or(feed);
            let message = format!("no price reaches the bots and their stops: {reason}");
            add(Topic::Feed, true, FEED_DOWN, "Market feed down", message);
        }
        Some(feed) if now.duration_since(heard) >= SILENCE => {
            let message = format!(
                "no price reaches the bots and their stops: the feed says \"{feed}\" and brings \
                 nothing"
            );
            add(Topic::Feed, true, FEED_DOWN, "Market feed silent", message);
        }
        _ => {}
    }

    if let Some(problem) = &health.history {
        let title = "Bots without history";
        add(
            Topic::History,
            false,
            HISTORY_MISSING,
            title,
            problem.clone(),
        );
    }
    if let Some(problem) = &health.unsaved {
        add(
            Topic::BotList,
            true,
            1,
            "Bot list not saved",
            problem.clone(),
        );
    }
    if let Some(problem) = &health.price_alerts {
        add(
            Topic::PriceAlerts,
            false,
            PRICE_ALERTS_STUCK,
            "Price alerts not working",
            problem.clone(),
        );
    }
    found
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use ap_api::RiskDay;
    use ap_core::types::RiskPolicy;

    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_765_700_000 + second).unwrap()
    }

    fn about(topic: Topic, critical: bool, patience: u32) -> Condition {
        Condition {
            topic,
            critical,
            patience,
            title: "Title",
            message: "message".to_owned(),
        }
    }

    /// Looks once a second over `seconds` and returns the seconds at which
    /// something was told.
    fn told(
        alerts: &mut Alerts,
        seconds: std::ops::Range<i64>,
        condition: Option<&Condition>,
    ) -> Vec<i64> {
        seconds
            .filter(|second| {
                let look = Look {
                    found: condition.cloned().into_iter().collect(),
                    bots_seen: true,
                    account_seen: true,
                };
                !alerts.look(look, at(*second)).told.is_empty()
            })
            .collect()
    }

    fn bot(number: u128) -> Topic {
        Topic::Bot(BotId::from_parts(1, number).unwrap())
    }

    #[test]
    fn an_alert_is_told_once_for_as_long_as_it_lasts() {
        let mut alerts = Alerts::default();
        let halted = about(bot(1), true, 1);
        assert_eq!(told(&mut alerts, 5..7_200, Some(&halted)), [5]);
        let active = alerts.active();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].since, at(5).as_millisecond());
        assert!(active[0].id.starts_with("bot:"), "{active:?}");

        let ended = alerts.look(
            Look {
                found: Vec::new(),
                bots_seen: true,
                account_seen: true,
            },
            at(7_200),
        );
        assert_eq!((ended.told.len(), ended.ended.len()), (0, 1));
        assert!(alerts.active().is_empty());
    }

    #[test]
    fn a_condition_must_hold_without_a_break_to_become_an_alert() {
        let mut alerts = Alerts::default();
        let feed = about(Topic::Feed, true, 60);
        assert!(told(&mut alerts, 0..59, Some(&feed)).is_empty());
        assert!(alerts.active().is_empty(), "not yet");
        assert!(told(&mut alerts, 59..60, None).is_empty());
        assert_eq!(told(&mut alerts, 60..200, Some(&feed)), [119]);
        // It began when it was first seen, not when it was told.
        assert_eq!(alerts.active()[0].since, at(60).as_millisecond());
    }

    #[test]
    fn getting_worse_is_news_and_getting_better_is_not() {
        let mut alerts = Alerts::default();
        let close = about(Topic::DailyLoss, false, 1);
        let reached = about(Topic::DailyLoss, true, 1);
        assert_eq!(told(&mut alerts, 0..10, Some(&close)), [0]);
        assert_eq!(told(&mut alerts, 10..20, Some(&reached)), [10]);
        assert!(told(&mut alerts, 20..30, Some(&close)).is_empty());
        assert!(!alerts.active()[0].critical, "the list says how it is now");
        assert!(told(&mut alerts, 30..40, Some(&reached)).is_empty());
    }

    #[test]
    fn an_alert_that_comes_back_waits_before_it_is_told_again() {
        let mut alerts = Alerts::default();
        let loss = about(Topic::DailyLoss, false, 1);
        assert_eq!(told(&mut alerts, 0..1, Some(&loss)), [0]);
        for minute in 1..20 {
            let second = minute * 60;
            assert!(told(&mut alerts, second..second + 1, None).is_empty());
            assert!(told(&mut alerts, second + 1..second + 2, Some(&loss)).is_empty());
            assert_eq!(alerts.active().len(), 1, "it is listed all the same");
        }
        // It came back while the first message was recent. If it stays, its owner
        // has to hear of it all the same.
        assert_eq!(told(&mut alerts, 1_200..7_200, Some(&loss)), [1_800]);
    }

    #[test]
    fn a_bot_that_halts_again_is_news_at_once() {
        let mut alerts = Alerts::default();
        let first = about(bot(1), true, 1);
        assert_eq!(told(&mut alerts, 0..5, Some(&first)), [0]);
        assert!(told(&mut alerts, 5..6, None).is_empty());
        assert_eq!(told(&mut alerts, 6..9, Some(&first)), [6]);
        let second = about(bot(2), true, 1);
        assert_eq!(told(&mut alerts, 9..12, Some(&second)), [9]);
    }

    #[test]
    fn what_could_not_be_read_keeps_its_alerts() {
        let mut alerts = Alerts::default();
        let found = vec![
            about(bot(1), true, 1),
            about(Topic::Drawdown, false, 1),
            about(Topic::Fault, false, 1),
        ];
        let all = Look {
            found,
            bots_seen: true,
            account_seen: true,
        };
        assert_eq!(alerts.look(all, at(0)).told.len(), 3);
        // The ledger is locked: neither the bots nor the account can be read.
        let news = alerts.look(Look::default(), at(1));
        assert_eq!(news.ended.len(), 1, "{news:?}");
        let active: Vec<bool> = alerts.active().iter().map(|alert| alert.critical).collect();
        assert_eq!(active, [true, false], "the most urgent first");
    }

    fn risk(daily_pnl_pct: f64, drawdown_pct: f64) -> RiskStatusResponse {
        let zero = rust_decimal::Decimal::ZERO;
        RiskStatusResponse {
            equity: zero,
            cash: zero,
            locked_margin: zero,
            unrealized_pnl: zero,
            gross_exposure: zero,
            day: Some(RiskDay {
                trading_day: "2026-12-14".to_owned(),
                timezone: "UTC".to_owned(),
                start_of_day_equity: zero,
                daily_pnl_pct,
                drawdown_pct,
            }),
            kill_switch: "off".to_owned(),
            policy: RiskPolicy {
                max_daily_loss_pct: 2.0,
                max_account_drawdown_pct: 10.0,
                ..RiskPolicy::default()
            },
            policy_source: "config".to_owned(),
            blackout_problem: None,
            books: Vec::new(),
        }
    }

    #[test]
    fn a_loss_is_an_alert_before_it_reaches_its_limit() {
        for (pnl, drawdown, expected) in [
            (0.0, 0.0, vec![]),
            (5.0, 0.0, vec![]),
            (-1.59, 7.9, vec![]),
            (-1.6, 0.0, vec![(Topic::DailyLoss, false)]),
            (
                -1.99,
                8.0,
                vec![(Topic::DailyLoss, false), (Topic::Drawdown, false)],
            ),
            // The order service refuses at the limit, not only beyond it.
            (
                -2.0,
                10.0,
                vec![(Topic::DailyLoss, true), (Topic::Drawdown, true)],
            ),
        ] {
            let found: Vec<(Topic, bool)> = limits(&risk(pnl, drawdown), 80.0)
                .iter()
                .map(|condition| (condition.topic, condition.critical))
                .collect();
            assert_eq!(found, expected, "{pnl} {drawdown}");
        }
        let text = &limits(&risk(-1.654, 0.0), 80.0)[0].message;
        assert!(text.contains("1.65%") && text.contains("2%"), "{text}");

        // A limit of zero stops every order. An account that lost nothing is not
        // told that it lost too much.
        let mut none = risk(0.0, 0.0);
        none.policy.max_daily_loss_pct = 0.0;
        assert!(limits(&none, 80.0).is_empty());
        let mut early = risk(-0.1, 0.0);
        early.day = None;
        assert!(limits(&early, 80.0).is_empty(), "the day has not begun");
    }

    #[test]
    fn a_trading_loop_that_fails_stands_still_or_recovered_is_told_apart() {
        let titles = |health: &Health, still: bool, now: i64| -> Vec<(&'static str, bool)> {
            trouble(health, still, at(now), at(now))
                .iter()
                .map(|condition| (condition.title, condition.critical))
                .collect()
        };
        let mut health = Health::default();
        health.tick(0, None, at(0));
        assert!(titles(&health, false, 0).is_empty());
        assert_eq!(titles(&health, true, 0), [("Trading loop stopped", true)]);

        health.tick(0, Some("database is locked".to_owned()), at(1));
        assert_eq!(titles(&health, false, 1), [("Trading loop failing", true)]);
        let text = &trouble(&health, false, at(1), at(1))[0].message;
        assert!(text.contains("database is locked"), "{text}");

        health.tick(0, None, at(2));
        assert_eq!(titles(&health, false, 2), [("Fault in the daemon", false)]);
        assert_eq!(
            titles(&health, false, 299),
            [("Fault in the daemon", false)]
        );
        assert!(titles(&health, false, 302).is_empty(), "it is over");
    }

    #[test]
    fn a_loop_stands_still_when_its_count_does() {
        let mut alerts = Alerts::default();
        let seen: Vec<bool> = [0, 4, 4, 4, 8]
            .into_iter()
            .map(|ticks| alerts.stands_still(ticks))
            .collect();
        assert_eq!(seen, [false, false, true, true, false]);
    }

    #[test]
    fn a_feed_without_prices_is_trouble_whatever_it_says_about_itself() {
        let found = |feed: Option<&str>, heard: i64, now: i64| -> Vec<Condition> {
            let mut health = Health::default();
            if let Some(feed) = feed {
                health.feed("down: the venue closed the stream".to_owned());
                health.feed(feed.to_owned());
            }
            trouble(&health, false, at(heard), at(now))
        };
        assert!(found(None, 0, 9_999).is_empty(), "no feed was asked for");
        assert!(found(Some("live on Kraken (3 symbols)"), 0, 59).is_empty());
        // The reason stays while the next attempt is under way.
        let down = found(Some("starting on Kraken"), 0, 0);
        assert_eq!(down[0].title, "Market feed down");
        assert!(down[0].message.contains("closed the stream"), "{down:?}");
        // A connection can stay open after the other side is gone.
        let silent = found(Some("live on Kraken (3 symbols)"), 0, 60);
        assert_eq!(silent[0].title, "Market feed silent");
        assert_eq!((silent[0].topic, silent[0].critical), (Topic::Feed, true));
    }

    #[test]
    fn what_is_told_at_once_is_one_notification() {
        assert_eq!(message(&[], "C:/l.sqlite"), None);
        let mut alerts = Alerts::default();
        let look = |found| Look {
            found,
            bots_seen: true,
            account_seen: true,
        };
        let one = alerts.look(look(vec![about(bot(1), true, 1)]), at(0)).told;
        let shown = message(&one, "C:/l.sqlite").unwrap();
        assert_eq!(
            (shown.title.as_str(), shown.text.as_str()),
            ("Title", "message")
        );
        assert_eq!(shown.ledger, "C:/l.sqlite");

        let both = vec![about(bot(2), true, 1), about(bot(3), true, 1)];
        let two = alerts.look(look(both), at(1)).told;
        let shown = message(&two, "C:/l.sqlite").unwrap();
        assert_eq!(shown.title, "2 alerts");
        assert_eq!(shown.text, "Title: message\nTitle: message");
    }

    #[test]
    fn bots_without_their_past_are_trouble() {
        let mut health = Health::default();
        health.history(Some("bots on BTC/USD 1m lack earlier bars: no".to_owned()));
        let found = trouble(&health, false, at(0), at(0));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].topic, found[0].critical), (Topic::History, false));
        assert!(found[0].message.contains("BTC/USD 1m"), "{found:?}");
    }

    #[test]
    fn price_alerts_that_do_not_work_are_trouble_until_they_do() {
        let mut health = Health::default();
        health.price_alerts(Some("no price alert is checked: no"));
        let found = trouble(&health, false, at(0), at(0));
        assert_eq!(found.len(), 1, "{found:?}");
        let topic = (found[0].topic, found[0].critical, found[0].patience);
        assert_eq!(topic, (Topic::PriceAlerts, false, PRICE_ALERTS_STUCK));
        assert!(found[0].message.contains("is checked"), "{found:?}");
        health.price_alerts(None);
        assert!(trouble(&health, false, at(0), at(0)).is_empty());
    }
}
