//! Order-shape validation and the market-data reads the trade path needs.

use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::money::Price;
use ap_core::types::{Instrument, MarketQuote};

use jiff::Timestamp;

use crate::venue::VenueError;

use super::commit::truncate;
use super::error::OmsError;
use super::risk_bridge::positive_price;
use super::{OmsService, PreviewRequest};

impl OmsService {
    /// Validates the order shape against the venue's rules and returns the
    /// instrument metadata.
    #[allow(clippy::too_many_lines)]
    pub(super) fn validated_instrument(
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
        self.check_increments(&instrument, request)?;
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

    /// Refuses a quantity or a price the instrument does not trade in (AP-015).
    ///
    /// A quantity finer than a lot is not only unrealistic: its notional can
    /// need more digits than exact money holds, and the venue then cannot fill
    /// the order it accepted. One order is exempt. A reduce-only order for
    /// exactly the book's whole position always passes, because a position
    /// opened before this rule may hold part of a lot and must stay closable.
    fn check_increments(
        &self,
        instrument: &Instrument,
        request: &PreviewRequest,
    ) -> Result<(), OmsError> {
        if !instrument.is_whole_lots(request.qty) {
            let held = self.book_position(request.book, &request.symbol)?;
            let closes_all =
                request.reduce_only && held.amount().abs() == request.qty.amount().abs();
            if !closes_all {
                return Err(OmsError::InvalidOrder {
                    reason: format!(
                        "quantity {} is not a whole number of lots: {} trades in steps of {}",
                        request.qty, request.symbol, instrument.lot_size
                    ),
                });
            }
        }
        for (what, price) in [("limit", request.limit_price), ("stop", request.stop_price)] {
            if let Some(price) = price
                && !instrument.is_on_tick(price)
            {
                return Err(OmsError::InvalidOrder {
                    reason: format!(
                        "{what} price {price} is between ticks: {} has a tick of {}",
                        request.symbol, instrument.tick_size
                    ),
                });
            }
        }
        Ok(())
    }

    /// Fetches `symbol`'s quote, refusing a missing or non-positive price.
    pub(super) fn fetch_quote(&self, symbol: &str) -> Result<MarketQuote, OmsError> {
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
    pub(super) fn feed_book(&mut self, symbol: &str) -> Result<(), OmsError> {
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
}
