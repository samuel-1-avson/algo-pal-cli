#![no_main]

use std::collections::BTreeMap;
use std::path::PathBuf;

use ap_config::config::load_from;
use ap_config::paths::AppPaths;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let paths = AppPaths {
        config_dir: PathBuf::from("fuzz-config"),
        data_dir: PathBuf::from("fuzz-data"),
        cache_dir: PathBuf::from("fuzz-cache"),
        log_dir: PathBuf::from("fuzz-logs"),
        history_dir: PathBuf::from("fuzz-history"),
    };
    let env = BTreeMap::new();
    let _ = load_from(&paths, Some(text), &env);
});
