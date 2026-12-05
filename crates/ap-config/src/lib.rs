//! Algo Pal configuration, paths, secrets, and logging.
//!
//! Layered configuration is loaded with figment; paths follow the platform
//! conventions in `TARGET_ARCHITECTURE` section 11.

pub mod config;
pub mod logging;
pub mod paths;
pub mod validate;
