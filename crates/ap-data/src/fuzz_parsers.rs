//! Fuzz-only parser entrypoints behind the off-by-default `fuzz-parsers` feature.
//!
//! These wrappers let the workspace-excluded `fuzz/` crate drive the private
//! parser seams of each adapter without opening sockets or touching the
//! filesystem. They are compiled only when `fuzz-parsers` is enabled (by the
//! fuzz crate's `ap-data` dependency) and are not part of the stable adapter
//! API. Each wrapper mirrors the production decode path with fixed request
//! constants and a deterministic clock.

pub use crate::coinbase::fuzz::parse_candles_body as parse_coinbase_candles_body;
pub use crate::coinbase_ws::fuzz::parse_ws_frame as parse_coinbase_ws_frame;
pub use crate::hyperliquid::rest::fuzz::parse_candles_body as parse_hyperliquid_candles_body;
pub use crate::hyperliquid::rest::fuzz::parse_l2_book_body as parse_hyperliquid_l2_book_body;
pub use crate::hyperliquid::rest::fuzz::parse_meta_and_asset_ctxs_body as parse_hyperliquid_meta_and_asset_ctxs_body;
pub use crate::hyperliquid::ws::fuzz::parse_ws_frames as parse_hyperliquid_ws_frames;
pub use crate::kraken::rest::fuzz::parse_depth_body as parse_kraken_depth_body;
pub use crate::kraken::rest::fuzz::parse_ohlc_body as parse_kraken_ohlc_body;
pub use crate::kraken::rest::fuzz::parse_ticker_body as parse_kraken_ticker_body;
pub use crate::kraken::ws::fuzz::parse_ws_frames as parse_kraken_ws_frames;
pub use crate::yahoo::fuzz::parse_chart_body as parse_yahoo_chart_body;
