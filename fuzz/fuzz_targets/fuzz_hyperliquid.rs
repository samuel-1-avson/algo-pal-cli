#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = ap_data::fuzz_parsers::parse_hyperliquid_ws_frames(text);
    let _ = ap_data::fuzz_parsers::parse_hyperliquid_meta_and_asset_ctxs_body(text);
    let _ = ap_data::fuzz_parsers::parse_hyperliquid_candles_body(text);
    let _ = ap_data::fuzz_parsers::parse_hyperliquid_l2_book_body(text);
});
