//! Static instrument registry loaded from `instruments.toml`.
//!
//! The registry is data, not a service: it is compiled into the binary with
//! `include_str!` and validated on load. Live quotes belong in `MarketQuote`.
