//! # waseemos-types
//!
//! Shared types, error definitions, and protocol structures used across all WaseemOS crates.
//!
//! This is the foundational crate — every other crate in the workspace depends on it.

pub mod channel;
pub mod config;
pub mod error;
pub mod message;
pub mod model;
pub mod session;
pub mod tool;

// Re-exports for convenience
pub use channel::ChannelKind;
pub use error::WaseemError;
pub use message::{ChatMessage, ContentBlock, MessageRole};
pub use model::ModelId;
pub use session::SessionKey;
pub use tool::{ToolCall, ToolDefinition, ToolResult};
