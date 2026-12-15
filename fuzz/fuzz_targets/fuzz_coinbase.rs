#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = ap_data::fuzz_parsers::parse_coinbase_ws_frame(text);
    let _ = ap_data::fuzz_parsers::parse_coinbase_candles_body(text);
});
