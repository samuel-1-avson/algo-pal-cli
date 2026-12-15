#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = ap_data::fuzz_parsers::parse_kraken_ws_frames(text);
    let _ = ap_data::fuzz_parsers::parse_kraken_ticker_body(text);
    let _ = ap_data::fuzz_parsers::parse_kraken_depth_body(text);
    let _ = ap_data::fuzz_parsers::parse_kraken_ohlc_body(text);
});
