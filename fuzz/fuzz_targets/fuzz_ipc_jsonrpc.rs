#![no_main]
//! Fuzzes the IPC v1 request-envelope parser (V-04/V-03).
//!
//! Exercises JSON parsing, strict envelope field checks, schema_version
//! validation, required members and parameter extraction through the same code
//! the daemon runs. Logging is disabled so rejected frames stay quiet.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(line) = std::str::from_utf8(data) {
        let _ = ap_api::ipc::fuzz_parse_request_line(line);
    }
});
