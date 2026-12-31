//! # waseemos-gateway
//!
//! Gateway: WebSocket + HTTP control plane for WaseemOS.

pub mod adapter_slots;
pub mod auth;
pub mod broadcast;
pub mod client;
pub mod control;
pub mod cron_scheduler;
mod file_rpc;
pub mod http_handler;
pub mod image_input;
pub mod login;
mod observability;
pub mod pairing;
pub mod plugins;
pub mod protocol;
pub mod repair;
pub mod runtime;
pub mod server;
pub mod service;
pub mod settings;
pub mod webhook;
pub(crate) mod webhook_store;
pub mod workspace_files;
pub mod ws_handler;

pub use server::GatewayServer;
