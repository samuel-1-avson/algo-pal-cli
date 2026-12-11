//! `algopal quote`: one public quote per symbol, with provenance.
//!
//! Symbols resolve through [`ProviderSet::resolve`], so a request is served by
//! an explicit venue table rather than a guess. Calls are sequential, and two
//! Kraken calls are spaced by [`KRAKEN_CALL_SPACING`] to stay inside the public
//! rate limit. No credential is read or sent.

use ap_data::Tick;
use serde_json::{Value, json};

use super::{KRAKEN_CALL_SPACING, Provider, ProviderSet, canonical_symbol};
use crate::cli::QuoteArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Run `algopal quote`.
///
/// # Errors
///
/// Returns a typed error for an unknown symbol or provider, and the mapped
/// venue error when the public endpoint fails.
pub async fn run(args: &QuoteArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let providers = ProviderSet::from_env()?;
    let mut rows: Vec<QuoteRow> = Vec::with_capacity(args.symbols.len());
    let mut kraken_calls: usize = 0;

    for raw in &args.symbols {
        let symbol = canonical_symbol(raw);
        let provider = ProviderSet::resolve(&symbol, args.provider)?;
        if provider == Provider::Kraken {
            if kraken_calls > 0 {
                tokio::time::sleep(KRAKEN_CALL_SPACING).await;
            }
            kraken_calls += 1;
        }
        let tick = providers.ticker(provider, &symbol).await?;
        rows.push(QuoteRow::new(tick, provider));
    }

    out.text(
        "SYMBOL      VENUE         BID           ASK           LAST          RECEIVED                  SOURCE",
    )?;
    for row in &rows {
        out.text(&row.line())?;
    }

    let quotes: Vec<Value> = rows.iter().map(QuoteRow::to_json).collect();
    Ok(Outcome::Done {
        data: json!({ "quotes": quotes }),
    })
}

/// One rendered quote.
#[derive(Debug)]
struct QuoteRow {
    /// Internal symbol that was requested.
    symbol: String,
    /// Venue that served it.
    provider: Provider,
    /// Best bid, rendered exactly as the venue published it.
    bid: Option<String>,
    /// Best ask.
    ask: Option<String>,
    /// Last trade, when the venue's quote carries one.
    last: Option<String>,
    /// Local receipt time, RFC 3339 UTC.
    received_at: String,
}

impl QuoteRow {
    /// Projects a normalized [`Tick`] into display form.
    fn new(tick: Tick, provider: Provider) -> Self {
        Self {
            symbol: tick.symbol,
            provider,
            bid: tick.bid.map(|price| price.to_string()),
            ask: tick.ask.map(|price| price.to_string()),
            last: tick.last.map(|price| price.to_string()),
            received_at: tick.received_at.to_string(),
        }
    }

    /// One aligned text row.
    fn line(&self) -> String {
        format!(
            "{:<11} {:<12} {:>13} {:>13} {:>13}  {:<24}  {} {}",
            self.symbol,
            self.provider.as_str(),
            cell(self.bid.as_deref()),
            cell(self.ask.as_deref()),
            cell(self.last.as_deref()),
            self.received_at,
            self.provider.as_str(),
            self.provider.endpoint(),
        )
    }

    /// The machine payload for this quote, including provenance.
    fn to_json(&self) -> Value {
        json!({
            "symbol": self.symbol,
            "venue": self.provider.as_str(),
            "bid": self.bid,
            "ask": self.ask,
            "last": self.last,
            "receivedAt": self.received_at,
            "provenance": {
                "provider": self.provider.as_str(),
                "endpoint": self.provider.endpoint(),
                "unofficial": self.provider.unofficial(),
            },
        })
    }
}

/// Renders an absent quote field as an em dash-free placeholder.
fn cell(value: Option<&str>) -> &str {
    value.unwrap_or("-")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use ap_core::Price;
    use ap_core::enums::ProviderId;
    use jiff::Timestamp;

    use super::QuoteRow;
    use crate::commands::Provider;

    fn tick() -> ap_data::Tick {
        ap_data::Tick {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            last: Some(Price::try_from("60000").unwrap()),
            bid: Some(Price::try_from("59999").unwrap()),
            ask: Some(Price::try_from("60001").unwrap()),
            bid_qty: None,
            ask_qty: None,
            open_24h: None,
            venue_time: None,
            received_at: Timestamp::from_millisecond(1_767_225_600_000).unwrap(),
            sequence: None,
        }
    }

    #[test]
    fn renders_prices_and_provenance() {
        let row = QuoteRow::new(tick(), Provider::Kraken);
        let json = row.to_json();

        assert_eq!(json["symbol"], "BTC/USD");
        assert_eq!(json["venue"], "KRAKEN");
        assert_eq!(json["bid"], "59999");
        assert_eq!(json["ask"], "60001");
        assert_eq!(json["last"], "60000");
        assert_eq!(json["provenance"]["provider"], "KRAKEN");
        assert_eq!(json["provenance"]["unofficial"], false);
        assert!(row.line().contains("BTC/USD"));
    }

    #[test]
    fn absent_fields_are_placeholders_not_zero() {
        let mut tick = tick();
        tick.last = None;
        tick.bid = None;
        let row = QuoteRow::new(tick, Provider::Kraken);

        assert!(row.line().matches('-').count() >= 2);
        assert!(row.to_json()["last"].is_null());
    }
}
