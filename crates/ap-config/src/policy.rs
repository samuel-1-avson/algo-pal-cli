//! Mapping from the user-facing [`RiskConfig`] to the risk engine's
//! [`RiskPolicy`] (P5-T15a; resolves the four overlapping concepts of B-28).
//!
//! `ap-config::RiskConfig` and `ap_core::RiskPolicy` describe the same limits in
//! two types, and nothing used to convert between them: a process that loaded
//! the config and evaluated risk would silently use one set and ignore the
//! other. [`to_policy`] makes the config the single source for the four fields
//! both types carry:
//!
//! | `RiskConfig` | `RiskPolicy` |
//! | --- | --- |
//! | `max_order_notional_usd: i64` (whole USD) | `max_order_notional_usd: Decimal` |
//! | `max_daily_loss_pct` | `max_daily_loss_pct` |
//! | `max_drawdown_pct` | `max_account_drawdown_pct` |
//! | `max_gross_leverage` | `max_gross_leverage` |
//!
//! Every other [`RiskPolicy`] field takes [`RiskPolicy::default`], because the
//! config file cannot express it yet: `max_position_concentration_pct`,
//! `max_leverage`, `max_spread_bps`, `max_data_age_seconds`,
//! `max_open_positions`, the five booleans (`kill_switch_active`,
//! `freeze_new_positions`, `reduce_only_mode`, `live_trading_locked`,
//! `blackout_window_enabled`), `blackout_minutes_before_after`,
//! `allow_shorting` and `kill_switch_level` are **not configurable yet**. They
//! stay at the engine default until a config field and a validator exist for
//! each; do not read a config value into them without adding that field first.
//!
//! `trading_day_time_zone` is the exception: [`to_policy_for`] takes it from
//! [`AppConfig::timezone`], which [`crate::validate`] checks as an IANA
//! identifier. [`to_policy`] keeps the UTC default because [`RiskConfig`]
//! carries no zone of its own.
//!
//! # `max_net_leverage`
//!
//! [`RiskConfig`] has no net-leverage limit, so the mapping sets
//! `max_net_leverage = max_gross_leverage`. Net exposure is the absolute signed
//! sum of position notionals, so for any book it is at most the gross exposure
//! (the sum of absolute notionals), and a one-sided book has net equal to gross.
//! Copying the cap therefore never admits more net risk than the operator asked
//! for, and it makes the two caps agree for the common long-only or short-only
//! case instead of leaving net at the policy default of `1.0x` and blocking a
//! book the operator explicitly allowed to run at `2.0x` gross.
//!
//! # Defaults
//!
//! The two types do **not** share defaults, and this mapping does not hide that:
//! the config defaults to a `5_000` USD order, a 2% daily loss and a 10%
//! drawdown, while `RiskPolicy::default` has `25_000` USD, 5% and 12%. Both
//! default to `1.0x` gross leverage. With the config as the source,
//! [`to_policy`] returns the config's values, which are the stricter ones. The
//! unmapped
//! fields still come from `RiskPolicy::default`, including
//! `trading_day_time_zone = "UTC"`, which is also the config default.

use ap_core::types::RiskPolicy;
use ap_core::{Currency, Money};

use crate::config::{AppConfig, RiskConfig};

/// Converts a configuration risk block into the policy the risk engine reads.
///
/// The four fields both types carry are taken from `config`; every other field
/// is [`RiskPolicy::default`], and the trading-day zone stays `UTC`. Use
/// [`to_policy_for`] when the full [`AppConfig`] is available so the
/// configured zone is honoured.
///
/// The conversion is total, not fallible: `max_order_notional_usd` is an `i64`,
/// so its decimal form always parses. The `unwrap_or_else` below can therefore
/// only run on a value that cannot occur, and it yields `0` (the strictest
/// single-order limit) rather than a silently permissive one.
#[must_use]
pub fn to_policy(config: &RiskConfig) -> RiskPolicy {
    policy_with_time_zone(config, "UTC")
}

/// Converts a full configuration, including its trading-day time zone.
///
/// [`AppConfig::timezone`] is validated as an IANA identifier before a config
/// is returned, so copying it verbatim cannot introduce an unresolvable zone.
/// [`RiskConfig`] alone carries no zone, which is why [`to_policy`] remains for
/// callers that only have the risk block.
#[must_use]
pub fn to_policy_for(config: &AppConfig) -> RiskPolicy {
    policy_with_time_zone(&config.risk, &config.timezone)
}

fn policy_with_time_zone(config: &RiskConfig, time_zone: &str) -> RiskPolicy {
    RiskPolicy {
        max_order_notional_usd: order_notional(config.max_order_notional_usd).amount(),
        max_daily_loss_pct: config.max_daily_loss_pct,
        max_account_drawdown_pct: config.max_drawdown_pct,
        max_gross_leverage: config.max_gross_leverage,
        max_net_leverage: config.max_gross_leverage,
        trading_day_time_zone: time_zone.to_owned(),
        ..RiskPolicy::default()
    }
}

/// The config's whole-dollar single-order limit as an exact USD amount.
///
/// `ap-config` does not depend on `rust_decimal` directly, so the conversion
/// goes through [`Money`], which owns the exact decimal representation and the
/// currency.
fn order_notional(amount_usd: i64) -> Money {
    Money::parse(&amount_usd.to_string(), Currency::Usd)
        .unwrap_or_else(|_| Money::zero(Currency::Usd))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]
mod tests {
    use ap_core::types::RiskPolicy;
    use ap_core::{Currency, Money};

    use super::{to_policy, to_policy_for};
    use crate::config::{AppConfig, RiskConfig};

    /// Parses an exact USD amount for comparison with the mapped policy.
    fn usd(amount: &str) -> ap_core::Money {
        Money::parse(amount, Currency::Usd).unwrap()
    }

    #[test]
    fn non_default_config_maps_every_covered_field() {
        let config = RiskConfig {
            max_order_notional_usd: 12_345,
            max_daily_loss_pct: 1.5,
            max_drawdown_pct: 7.25,
            max_gross_leverage: 2.5,
        };

        let policy = to_policy(&config);

        assert_eq!(
            policy.max_order_notional_usd,
            usd("12345").amount(),
            "the whole-dollar config value becomes exact USD"
        );
        assert_eq!(policy.max_daily_loss_pct, 1.5);
        assert_eq!(policy.max_account_drawdown_pct, 7.25);
        assert_eq!(policy.max_gross_leverage, 2.5);
        assert_eq!(
            policy.max_net_leverage, policy.max_gross_leverage,
            "net leverage follows gross when the config has no net limit"
        );
    }

    #[test]
    fn unmapped_fields_keep_the_policy_defaults() {
        let config = RiskConfig {
            max_order_notional_usd: 12_345,
            max_daily_loss_pct: 1.5,
            max_drawdown_pct: 7.25,
            max_gross_leverage: 2.5,
        };
        let defaults = RiskPolicy::default();
        let policy = to_policy(&config);

        assert_eq!(
            policy.max_position_concentration_pct,
            defaults.max_position_concentration_pct
        );
        assert_eq!(policy.max_leverage, defaults.max_leverage);
        assert_eq!(policy.max_spread_bps, defaults.max_spread_bps);
        assert_eq!(policy.max_data_age_seconds, defaults.max_data_age_seconds);
        assert_eq!(policy.max_open_positions, defaults.max_open_positions);
        assert_eq!(policy.kill_switch_active, defaults.kill_switch_active);
        assert_eq!(policy.freeze_new_positions, defaults.freeze_new_positions);
        assert_eq!(policy.reduce_only_mode, defaults.reduce_only_mode);
        assert_eq!(policy.live_trading_locked, defaults.live_trading_locked);
        assert!(
            policy.live_trading_locked,
            "the mapped policy must keep real-money execution locked"
        );
        assert_eq!(
            policy.blackout_window_enabled,
            defaults.blackout_window_enabled
        );
        assert_eq!(
            policy.blackout_minutes_before_after,
            defaults.blackout_minutes_before_after
        );
        assert_eq!(policy.allow_shorting, defaults.allow_shorting);
        assert_eq!(
            policy.trading_day_time_zone, "UTC",
            "`to_policy` only sees the risk block, so it keeps the UTC default"
        );
        assert_eq!(policy.kill_switch_level, defaults.kill_switch_level);
    }

    #[test]
    fn default_config_lands_on_the_config_defaults_and_the_policy_defaults_elsewhere() {
        let config = RiskConfig::default();
        let policy_defaults = RiskPolicy::default();
        let policy = to_policy(&config);

        // B-28: where both types carry a value, the config wins; the two
        // defaults now agree on leverage (1.0x, the stricter choice), and the
        // config's single-order limit is stricter than the policy default.
        assert_eq!(policy.max_order_notional_usd, usd("5000").amount());
        assert_eq!(policy.max_daily_loss_pct, 2.0);
        assert_eq!(policy.max_account_drawdown_pct, 10.0);
        assert_eq!(policy.max_gross_leverage, 1.0);
        assert_eq!(policy.max_net_leverage, 1.0);
        assert_ne!(
            policy.max_order_notional_usd, policy_defaults.max_order_notional_usd,
            "the config default (5000) is stricter than the policy default (25000)"
        );
        assert_eq!(
            policy.max_gross_leverage, policy_defaults.max_gross_leverage,
            "the config and policy defaults must agree on leverage (B-28)"
        );

        // Everything the config cannot express still agrees with the policy.
        assert_eq!(
            policy.max_position_concentration_pct,
            policy_defaults.max_position_concentration_pct
        );
        assert_eq!(
            policy.max_data_age_seconds,
            policy_defaults.max_data_age_seconds
        );
        assert_eq!(
            policy.live_trading_locked,
            policy_defaults.live_trading_locked
        );
        assert_eq!(policy.allow_shorting, policy_defaults.allow_shorting);
        assert_eq!(
            policy.trading_day_time_zone,
            policy_defaults.trading_day_time_zone
        );
    }

    #[test]
    fn full_config_zone_reaches_the_trading_day_zone() {
        let config = AppConfig {
            timezone: "America/New_York".to_owned(),
            risk: RiskConfig {
                max_daily_loss_pct: 1.25,
                ..RiskConfig::default()
            },
            ..AppConfig::default()
        };

        let policy = to_policy_for(&config);

        assert_eq!(policy.trading_day_time_zone, "America/New_York");
        assert_eq!(policy.max_daily_loss_pct, 1.25);
        assert_eq!(policy.max_net_leverage, policy.max_gross_leverage);
    }

    #[test]
    fn full_config_default_keeps_utc_as_the_trading_day_zone() {
        let policy = to_policy_for(&AppConfig::default());

        assert_eq!(policy.trading_day_time_zone, "UTC");
    }
}
