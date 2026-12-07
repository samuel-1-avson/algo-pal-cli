//! The framed ASCII telemetry card.
//!
//! Ports `renderAsciiTelemetryCard` from `lib/terminal/ascii-art.ts`: a fixed
//! 62-cell box with the live price, three oscillator/order-book progress bars,
//! and the paper account summary. Missing sections degrade exactly like the
//! reference (`SYNCING`, `WAIT`, `PENDING`, `$100,000.00`).

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use super::numfmt::{pad_end, pad_start, to_fixed, to_locale_string};
use super::price::format_terminal_price;

/// Width between the card's two `|` borders.
const INNER_WIDTH: usize = 62;

/// Quote summary drawn on the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelemetryQuote<'a> {
    /// Provider tag, for example `HYPERLIQUID`.
    pub provider: &'a str,
    /// Last price.
    pub price: Option<f64>,
    /// 24-hour change in percent.
    pub change_pct_24h: Option<f64>,
    /// Provider status, for example `LIVE`.
    pub status: &'a str,
}

/// Indicator summary drawn on the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelemetryIndicators<'a> {
    /// RSI over 14 bars.
    pub rsi14: Option<f64>,
    /// Stochastic `%K`.
    pub stoch_k: Option<f64>,
    /// ADX over 14 bars.
    pub adx14: Option<f64>,
    /// Supertrend direction, `UP` or `DOWN`.
    pub supertrend_dir: Option<&'a str>,
    /// Market-regime classification.
    pub regime: Option<&'a str>,
}

/// Order-book summary drawn on the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelemetryOrderBook {
    /// Imbalance ratio in `[-1, 1]`, positive meaning bid-heavy.
    pub imbalance_ratio: Option<f64>,
    /// Quoted spread in basis points.
    pub spread_bps: Option<f64>,
}

/// Paper-account summary drawn on the card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelemetryPortfolio {
    /// Account equity in US dollars.
    pub equity_usd: f64,
    /// Drawdown from peak, in percent.
    pub drawdown_pct: f64,
    /// Number of open positions.
    pub position_count: usize,
}

/// Inputs to [`TelemetryCard::render`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelemetryCard<'a> {
    /// Instrument symbol.
    pub symbol: &'a str,
    /// Bar interval label.
    pub timeframe: &'a str,
    /// Latest quote, when one has arrived.
    pub quote: Option<TelemetryQuote<'a>>,
    /// Latest indicator snapshot, when one has been computed.
    pub indicators: Option<TelemetryIndicators<'a>>,
    /// Latest order-book snapshot, when one has arrived.
    pub order_book: Option<TelemetryOrderBook>,
    /// Latest paper-account snapshot, when one exists.
    pub portfolio: Option<TelemetryPortfolio>,
    /// Use strict ASCII bar glyphs.
    pub strict_ascii: bool,
}

impl TelemetryCard<'_> {
    /// Renders the fixed-width card.
    #[must_use]
    #[allow(clippy::too_many_lines)] // one literal port of a single reference function
    pub fn render(&self) -> String {
        let border = format!("+{}+", "-".repeat(INNER_WIDTH));
        let line = |content: &str| format!("| {} |", pad_end(content, INNER_WIDTH - 2, ' '));

        let provider = self.quote.map_or("SYNCING", |quote| quote.provider);
        let status = self.quote.map_or("WAIT", |quote| quote.status);
        let price = format_terminal_price(self.quote.and_then(|quote| quote.price));
        let change = match self.quote.and_then(|quote| quote.change_pct_24h) {
            Some(change) => format!(
                "{}{}%",
                if change >= 0.0 { "+" } else { "" },
                to_fixed(change, 2)
            ),
            None => "--".to_owned(),
        };

        let header = format!(
            "LIVE TELEMETRY // {} ({}) [{}]",
            self.symbol, self.timeframe, provider
        );
        let price_line = format!(
            "PRICE: {} 24H: {} STATUS: {}",
            pad_end(&price, 11, ' '),
            pad_end(&change, 9, ' '),
            status
        );

        let indicators = self.indicators;
        let rsi = indicators.and_then(|values| values.rsi14);
        let rsi_bar = progress_bar(rsi.unwrap_or(50.0), 0.0, 100.0, 14, self.strict_ascii);
        let rsi_text = match rsi {
            Some(value) => pad_start(&to_fixed(value, 1), 5, ' '),
            None => "   --".to_owned(),
        };
        let regime = indicators
            .and_then(|values| values.regime)
            .unwrap_or("PENDING");
        let rsi_line = format!("RSI(14)  {rsi_bar} {rsi_text}  REGIME: {regime}");

        let stochastic = indicators.and_then(|values| values.stoch_k);
        let stochastic_bar = progress_bar(
            stochastic.unwrap_or(50.0),
            0.0,
            100.0,
            14,
            self.strict_ascii,
        );
        let stochastic_text = match stochastic {
            Some(value) => pad_start(&to_fixed(value, 0), 5, ' '),
            None => "   --".to_owned(),
        };
        let adx = match indicators.and_then(|values| values.adx14) {
            Some(value) => to_fixed(value, 1),
            None => "--".to_owned(),
        };
        let direction = indicators
            .and_then(|values| values.supertrend_dir)
            .unwrap_or("--");
        let stochastic_line = format!(
            "STOCH %K {stochastic_bar} {stochastic_text}  ADX: {} ST: {direction}",
            pad_end(&adx, 5, ' ')
        );

        let bid_share = normalize_imbalance(self.order_book.and_then(|book| book.imbalance_ratio));
        let imbalance_bar = progress_bar(bid_share, 0.0, 1.0, 14, self.strict_ascii);
        let bid_percent = super::numfmt::round_index(bid_share * 100.0);
        let spread = match self.order_book.and_then(|book| book.spread_bps) {
            Some(spread) => format!("{}bps", to_fixed(spread, 2)),
            None => "--".to_owned(),
        };
        let book_line = format!(
            "L2 BOOK  {imbalance_bar} {}%B  SPREAD: {spread}",
            pad_start(&bid_percent.to_string(), 3, ' ')
        );

        let portfolio = self.portfolio;
        let equity = match portfolio {
            Some(values) => format!("${}", to_locale_string(values.equity_usd, 2, 2)),
            None => "$100,000.00".to_owned(),
        };
        let drawdown = match portfolio {
            Some(values) => format!("-{}%", to_fixed(values.drawdown_pct, 2)),
            None => "0.00%".to_owned(),
        };
        let positions = portfolio.map_or(0, |values| values.position_count);
        let portfolio_line =
            format!("EQUITY: {equity}   DD: {drawdown}   POSITIONS: {positions} (PAPER)");

        [
            border.clone(),
            line(&header),
            border.clone(),
            line(&price_line),
            line(&rsi_line),
            line(&stochastic_line),
            line(&book_line),
            border.clone(),
            line(&portfolio_line),
            border,
        ]
        .join("\n")
    }
}

/// Converts an order-book imbalance ratio into a bid share in `[0, 1]`.
///
/// A missing or non-finite ratio reads as a balanced book (`0.5`).
#[allow(clippy::manual_midpoint)] // the reference's summation order is parity-critical
fn normalize_imbalance(imbalance: Option<f64>) -> f64 {
    match imbalance {
        Some(ratio) if ratio.is_finite() => ((ratio + 1.0) / 2.0).clamp(0.0, 1.0),
        _ => 0.5,
    }
}

/// Renders the reference's `[####....]` progress bar.
///
/// The width is clamped to `[4, 40]`; a zero span centres the fill at half.
#[allow(clippy::float_cmp)] // `span === 0` is the reference's exact check
#[allow(clippy::cast_precision_loss)] // the width is a bounded 4..=40 cells
fn progress_bar(value: f64, min: f64, max: f64, width: usize, strict_ascii: bool) -> String {
    let safe_width = width.clamp(4, 40);
    let span = max - min;
    let ratio = if span == 0.0 {
        0.5
    } else if value.is_finite() {
        ((value - min) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = super::numfmt::round_index(ratio * safe_width as f64).min(safe_width);
    let empty = safe_width - filled;
    let fill_char = if strict_ascii { '#' } else { '=' };
    format!(
        "[{}{}]",
        fill_char.to_string().repeat(filled),
        ".".repeat(empty)
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{
        TelemetryCard, TelemetryIndicators, TelemetryOrderBook, TelemetryPortfolio, TelemetryQuote,
    };

    #[test]
    fn a_card_without_data_keeps_the_reference_defaults() {
        let card = TelemetryCard {
            symbol: "BTC/USD",
            timeframe: "1h",
            quote: None,
            indicators: None,
            order_book: None,
            portfolio: None,
            strict_ascii: true,
        };
        let rendered = card.render();
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 10);
        assert!(lines.iter().all(|line| line.chars().count() == 64));
        assert!(lines[0].starts_with('+'));
        assert!(lines[1].contains("[SYNCING]"));
        assert!(lines[3].contains("STATUS: WAIT"));
        assert!(lines[4].contains("REGIME: PENDING"));
        assert!(lines[8].contains("EQUITY: $100,000.00"));
        assert!(lines[8].contains("POSITIONS: 0 (PAPER)"));
    }

    #[test]
    fn populated_card_lines_match_the_reference_layout() {
        let card = TelemetryCard {
            symbol: "BTC/USD",
            timeframe: "1h",
            quote: Some(TelemetryQuote {
                provider: "HYPERLIQUID",
                price: Some(44_412.0),
                change_pct_24h: Some(0.84),
                status: "LIVE",
            }),
            indicators: Some(TelemetryIndicators {
                rsi14: Some(44.7),
                stoch_k: Some(78.0),
                adx14: Some(52.7),
                supertrend_dir: Some("DOWN"),
                regime: Some("TRENDING_DOWN"),
            }),
            order_book: Some(TelemetryOrderBook {
                imbalance_ratio: Some(0.21),
                spread_bps: Some(0.17),
            }),
            portfolio: Some(TelemetryPortfolio {
                equity_usd: 104_250.0,
                drawdown_pct: 0.0,
                position_count: 1,
            }),
            strict_ascii: true,
        };
        assert_eq!(
            card.render(),
            concat!(
                "+--------------------------------------------------------------+\n",
                "| LIVE TELEMETRY // BTC/USD (1h) [HYPERLIQUID]                 |\n",
                "+--------------------------------------------------------------+\n",
                "| PRICE: 44,412.0    24H: +0.84%    STATUS: LIVE               |\n",
                "| RSI(14)  [######........]  44.7  REGIME: TRENDING_DOWN       |\n",
                "| STOCH %K [###########...]    78  ADX: 52.7  ST: DOWN         |\n",
                "| L2 BOOK  [########......]  61%B  SPREAD: 0.17bps             |\n",
                "+--------------------------------------------------------------+\n",
                "| EQUITY: $104,250.00   DD: -0.00%   POSITIONS: 1 (PAPER)      |\n",
                "+--------------------------------------------------------------+"
            )
        );
    }
}
