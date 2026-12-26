//! # waseemos-config
//!
//! Configuration schema, validation, file I/O, and hot-reload for WaseemOS.

pub mod env_compat;
pub mod io;
pub mod paths;
pub mod schema;
pub mod secrets;
pub mod validation;

pub use schema::WaseemosConfig;
