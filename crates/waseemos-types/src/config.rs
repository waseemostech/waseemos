//! Configuration-related types (used by waseemos-config and other crates).

use serde::{Deserialize, Serialize};

/// Build info embedded at compile time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildInfo {
    pub version: String,
    pub git_commit: Option<String>,
    pub build_time: String,
    pub rust_version: String,
    pub target: String,
}

impl BuildInfo {
    /// Create build info from compile-time environment variables.
    pub fn from_env() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            git_commit: option_env!("WASEEM_GIT_COMMIT").map(String::from),
            build_time: chrono::DateTime::from_timestamp(
                env!("WASEEM_BUILD_SECONDS")
                    .parse()
                    .expect("validated build timestamp"),
                0,
            )
            .expect("valid build timestamp")
            .to_rfc3339(),
            rust_version: env!("WASEEM_RUST_VERSION").into(),
            target: env!("WASEEM_BUILD_TARGET").into(),
        }
    }
}
