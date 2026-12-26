//! # waseemos-infra
//!
//! Infrastructure primitives with live production callers: the gateway data-directory
//! lock, operator execution approvals, device pairing grants and browser URL opening.
//!
//! The former speculative modules (`bonjour`, `dotenv`, `env`, `fetch`, `heartbeat`,
//! `os_summary`, `ports`, `restart`, `shell_env`, `ssh_tunnel`, `tailscale`) had no
//! production callers and were deleted in `W-P1-04`. `.env` files are never loaded
//! implicitly and login-shell environments are never imported; configuration comes
//! from the JSON5 config file, process environment and CLI flags only.

pub mod device_pairing;
pub mod exec_approvals;
pub mod gateway_lock;
pub mod open_url;
