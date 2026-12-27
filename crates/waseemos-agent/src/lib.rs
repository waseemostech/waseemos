//! # waseemos-agent
//!
//! Waseem Agent runtime: the core agent loop, tool execution, skills, context
//! budgeting and hardened Docker-backed command execution exposed as `sandbox_exec`.
//!
//! The unintegrated `EmbeddedBlockChunker`, `ModelSelection` and `SubagentRegistry`
//! exports had zero production callers and were deleted in `W-P1-06`.

pub mod compaction;
pub mod context_guard;
pub mod context_manager;
pub mod runner;
pub mod sandbox;
pub mod skills;
pub mod system_prompt;
pub mod tools;

pub use compaction::Compaction;
pub use context_guard::ContextWindowGuard;
pub use runner::{AgentEvent, AgentRunner};
pub use sandbox::Sandbox;
pub use skills::{SkillDefinition, SkillsManager};
pub use system_prompt::{build_agent_system_prompt, SystemPromptParams};
pub use tools::ToolRegistry;
