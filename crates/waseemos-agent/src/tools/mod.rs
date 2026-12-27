use async_trait::async_trait;
use std::collections::HashMap;
use waseemos_types::session::SessionState;
use waseemos_types::tool::{ToolCall, ToolDefinition, ToolPolicy, ToolResult};
use waseemos_types::WaseemError;

pub mod bash;
pub mod browser;
#[cfg(windows)]
pub mod desktop;
pub mod files;
pub mod media;
pub mod memory;
pub mod plan;
pub mod process;
pub mod process_tree;
pub mod read;
pub mod sandbox;
pub mod skills;

#[async_trait]
pub trait AgentTool: Send + Sync {
    /// Get the definition for this tool (name, description, schema).
    fn definition(&self) -> ToolDefinition;

    /// Execute the tool with the given input.
    async fn execute(
        &self,
        call: &ToolCall,
        session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError>;

    /// Release any per-session resources owned by this tool (for example open
    /// browser tabs when a session is reset or deleted).
    async fn close_session(&self, _owner: &str) {}

    /// Release all resources owned by this tool on gateway shutdown.
    async fn close_all(&self) {}
}

/// Cancels a still-pending approval when the awaiting tool-call future is
/// dropped (client disconnect, `agent.abort`, gateway shutdown) so a later
/// operator click can never execute a command whose run is already gone.
struct PendingApprovalGuard<'a> {
    approvals: &'a waseemos_infra::exec_approvals::ExecApprovals,
    id: String,
    armed: bool,
}

impl Drop for PendingApprovalGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.approvals.cancel_pending(
                &self.id,
                "Run was interrupted before the operator resolved the approval",
            );
        }
    }
}

/// Registry of available tools for an agent.
#[derive(Clone)]
pub struct ToolRegistry {
    tools: HashMap<String, std::sync::Arc<dyn AgentTool>>,
    workspace: std::path::PathBuf,
    policy: ToolPolicy,
    approvals: Option<std::sync::Arc<waseemos_infra::exec_approvals::ExecApprovals>>,
    access: waseemos_config::schema::AgentAccess,
    browser_enabled: bool,
    media: std::sync::Arc<std::sync::RwLock<waseemos_config::schema::MediaToolsConfig>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
            workspace: std::path::PathBuf::from("."),
            policy: ToolPolicy::default(),
            approvals: None,
            access: waseemos_config::schema::AgentAccess::Full,
            browser_enabled: true,
            media: std::sync::Arc::new(std::sync::RwLock::new(
                waseemos_config::schema::MediaToolsConfig::default(),
            )),
        }
    }

    /// Return a registry initialized with all default tools.
    pub fn default_tools() -> Result<Self, WaseemError> {
        Self::for_workspace(&waseemos_config::paths::default_workspace(), true)
    }

    pub fn for_workspace(
        workspace: &std::path::Path,
        browser_enabled: bool,
    ) -> Result<Self, WaseemError> {
        std::fs::create_dir_all(workspace)?;
        let mut registry = Self::new();
        registry.workspace = workspace.canonicalize()?;
        registry.register(Box::new(bash::BashTool));
        registry.register(Box::new(sandbox::SandboxTool::new(
            registry.workspace.clone(),
        )));
        registry.register(Box::new(read::ReadTool));
        let edits = std::sync::Arc::new(std::sync::Mutex::new(()));
        for name in ["write", "edit", "search"] {
            registry.register(Box::new(files::FileTool::new(name, edits.clone())));
        }
        registry.register(Box::new(plan::PlanTool));
        registry.register(Box::new(process::ProcessTool::new()));
        registry.register(Box::new(browser::BrowserTool::new(
            workspace.join(".waseemos/artifacts"),
        )));
        #[cfg(windows)]
        registry.register(Box::new(desktop::DesktopTool::new(
            workspace.join(".waseemos/artifacts"),
        )));
        registry.browser_enabled = browser_enabled;
        registry.register(Box::new(memory::MemoryTool::at_path(
            workspace.join(".waseemos/memory"),
        )?));
        let media_state = media::MediaState::new(registry.media.clone());
        registry.register(Box::new(media::AudioTool::new(media_state.clone())));
        registry.register(Box::new(media::VideoTool::new(media_state.clone())));
        registry.register(Box::new(media::TranscribeTool::new(media_state)));
        Ok(registry)
    }

    pub fn execution_directory(
        &self,
        input: &serde_json::Value,
    ) -> Result<std::path::PathBuf, WaseemError> {
        let requested = std::path::Path::new(input["cwd"].as_str().unwrap_or("."));
        let resolved = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.workspace.join(requested)
        }
        .canonicalize()?;
        self.check_scope(&resolved)?;
        Ok(resolved)
    }
    pub fn configure(
        &mut self,
        config: &waseemos_config::schema::AgentConfig,
        browser_enabled: bool,
    ) {
        self.access = config.access;
        self.browser_enabled = browser_enabled;
        self.policy = ToolPolicy {
            allow: config.tool_allow.clone(),
            deny: config.tool_deny.clone(),
        };
    }

    /// Apply live `tools.media` settings (enable flag, binary paths, limits).
    pub fn configure_media(&mut self, media: &waseemos_config::schema::MediaToolsConfig) {
        if let Ok(mut guard) = self.media.write() {
            *guard = media.clone();
        }
    }
    fn check_scope(&self, path: &std::path::Path) -> Result<(), WaseemError> {
        if self.access == waseemos_config::schema::AgentAccess::Workspace
            && !path.starts_with(&self.workspace)
        {
            return Err(WaseemError::Unauthorized(
                "Path is outside the configured workspace file scope".into(),
            ));
        }
        Ok(())
    }
    fn resolve_file(&self, value: &str) -> Result<std::path::PathBuf, WaseemError> {
        let requested = std::path::Path::new(value);
        let path = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.workspace.join(requested)
        };
        let resolved = if path.try_exists()? {
            path.canonicalize()?
        } else {
            let parent = path
                .parent()
                .ok_or_else(|| WaseemError::Config("File path needs a parent".into()))?
                .canonicalize()?;
            parent.join(
                path.file_name()
                    .ok_or_else(|| WaseemError::Config("File name required".into()))?,
            )
        };
        self.check_scope(&resolved)?;
        Ok(resolved)
    }

    /// Resolve an output path (file or directory that may not exist yet).
    ///
    /// `.`/`..` are normalized lexically and the deepest existing ancestor is
    /// canonicalized so symlinks cannot escape the configured file scope.
    fn resolve_output(&self, value: &str) -> Result<std::path::PathBuf, WaseemError> {
        use std::path::Component;
        let requested = std::path::Path::new(value);
        let joined = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            self.workspace.join(requested)
        };
        let mut normalized = std::path::PathBuf::new();
        for component in joined.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    normalized.pop();
                }
                other => normalized.push(other.as_os_str()),
            }
        }
        let mut existing = normalized.clone();
        let mut tail = Vec::new();
        while !existing.exists() {
            match existing.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    existing = existing
                        .parent()
                        .map(std::path::Path::to_path_buf)
                        .ok_or_else(|| {
                            WaseemError::Config("Output path needs an existing parent".into())
                        })?;
                }
                None => {
                    return Err(WaseemError::Config(
                        "Output path needs an existing parent".into(),
                    ))
                }
            }
        }
        let mut canonical = existing.canonicalize()?;
        for part in tail.into_iter().rev() {
            canonical.push(part);
        }
        self.check_scope(&canonical)?;
        Ok(canonical)
    }
    /// Set the execution-approval backend used when `exec_approval_required` is on.
    pub fn set_approvals(
        &mut self,
        approvals: Option<std::sync::Arc<waseemos_infra::exec_approvals::ExecApprovals>>,
    ) {
        self.approvals = approvals;
    }

    /// The exact-name / `"*"` tool policy currently in force.
    pub fn policy(&self) -> &ToolPolicy {
        &self.policy
    }

    fn is_allowed(&self, name: &str) -> bool {
        let media_tool = matches!(name, "audio" | "video" | "transcribe");
        let media_enabled = self
            .media
            .read()
            .map(|media| media.enabled)
            .unwrap_or(false);
        (!media_tool || media_enabled)
            && (name != "browser" || self.browser_enabled)
            && (name != "desktop" || self.access == waseemos_config::schema::AgentAccess::Full)
            && (name == "skills" || self.policy.is_allowed(name))
    }
    pub fn register(&mut self, tool: Box<dyn AgentTool>) {
        let def = tool.definition();
        self.tools.insert(def.name, std::sync::Arc::from(tool));
    }

    pub fn get(&self, name: &str) -> Option<&dyn AgentTool> {
        self.tools.get(name).map(|t| t.as_ref())
    }

    /// Close per-session resources across all registered tools (e.g. open browser tabs).
    pub async fn close_session_resources(&self, owner: &str) {
        let tools: Vec<_> = self.tools.values().cloned().collect();
        for tool in tools {
            tool.close_session(owner).await;
        }
    }

    /// Close all tool-owned resources on gateway shutdown (e.g. Chromium child processes).
    pub async fn close_all_resources(&self) {
        let tools: Vec<_> = self.tools.values().cloned().collect();
        for tool in tools {
            tool.close_all().await;
        }
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions: Vec<_> = self
            .tools
            .values()
            .map(|t| t.definition())
            .filter(|definition| self.is_allowed(&definition.name))
            .collect();
        definitions.sort_by(|a, b| a.name.cmp(&b.name));
        definitions
    }

    pub async fn execute(
        &self,
        call: &ToolCall,
        session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        if !self.is_allowed(&call.name) {
            return Ok(ToolResult::error(
                &call.id,
                format!("Tool {} is denied by policy", call.name),
            ));
        }
        let mut call = call.clone();
        if matches!(call.name.as_str(), "read" | "write" | "edit" | "search") {
            if let Some(path) = call.input["path"].as_str() {
                call.input["path"] = serde_json::json!(self.resolve_file(path)?.to_string_lossy());
            }
        }
        if matches!(call.name.as_str(), "audio" | "video" | "transcribe") {
            if let Some(path) = call.input.get("path").and_then(|value| value.as_str()) {
                call.input["path"] = serde_json::json!(self.resolve_file(path)?.to_string_lossy());
            }
            for key in ["output", "output_dir"] {
                if let Some(value) = call.input.get(key).and_then(|value| value.as_str()) {
                    call.input[key] =
                        serde_json::json!(self.resolve_output(value)?.to_string_lossy());
                }
            }
        }
        if call.name == "exec" || (call.name == "process" && call.input["action"] == "start") {
            let cwd = self
                .execution_directory(&call.input)?
                .to_string_lossy()
                .into_owned();
            call.input["cwd"] = serde_json::json!(cwd);
            if let Some(approvals) = &self.approvals {
                let command = call.input["command"]
                    .as_str()
                    .filter(|command| !command.trim().is_empty())
                    .ok_or_else(|| WaseemError::Config("command is required".into()))?
                    .to_owned();
                if let Some(id) = call.input["approval_id"].as_str() {
                    // Pre-approved via RPC: one-time consume bound to the exact
                    // command and working directory (replay/tamper rejected).
                    if let Err(error) = approvals.consume_in_directory(id, &command, &cwd).await {
                        return Ok(ToolResult::error(&call.id, error.to_string()));
                    }
                } else {
                    // Intercept the command and suspend on a real notification
                    // until a human operator resolves it, the TTL expires, or
                    // the run is interrupted (guard cancels the pending record).
                    let session_id = session.key.canonical();
                    let approval = approvals
                        .request_for_agent(
                            command.clone(),
                            cwd.clone(),
                            session_id,
                            waseemos_infra::exec_approvals::DEFAULT_APPROVAL_TTL_SECS,
                        )
                        .await?;
                    let mut rx = approvals.subscribe(&approval.id).ok_or_else(|| {
                        WaseemError::Gateway("Approval waiter was not registered".into())
                    })?;
                    let mut guard = PendingApprovalGuard {
                        approvals,
                        id: approval.id.clone(),
                        armed: true,
                    };
                    let remaining = (approval.expires_at - chrono::Utc::now())
                        .to_std()
                        .unwrap_or(std::time::Duration::ZERO);
                    let deadline = tokio::time::Instant::now() + remaining;
                    loop {
                        let status = *rx.borrow();
                        if status != waseemos_infra::exec_approvals::ApprovalStatus::Pending {
                            break;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep_until(deadline) => {
                                approvals.expire_pending(&approval.id);
                                break;
                            }
                            changed = rx.changed() => {
                                if changed.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    guard.armed = false;
                    use waseemos_infra::exec_approvals::ApprovalStatus;
                    let final_status = *rx.borrow();
                    drop(rx);
                    match final_status {
                        ApprovalStatus::Approved => {
                            if let Err(error) = approvals
                                .consume_in_directory(&approval.id, &command, &cwd)
                                .await
                            {
                                return Ok(ToolResult::error(&call.id, error.to_string()));
                            }
                        }
                        ApprovalStatus::Denied => {
                            let reason = approvals
                                .get(&approval.id)
                                .await
                                .and_then(|approval| approval.reason)
                                .filter(|reason| !reason.trim().is_empty())
                                .map(|reason| format!(": {reason}"))
                                .unwrap_or_default();
                            return Ok(ToolResult::error(
                                &call.id,
                                format!("Execution denied by operator{reason}"),
                            ));
                        }
                        ApprovalStatus::Expired => {
                            return Ok(ToolResult::error(
                                &call.id,
                                "Execution approval expired before the operator responded; command was not executed",
                            ));
                        }
                        ApprovalStatus::Cancelled => {
                            return Ok(ToolResult::error(
                                &call.id,
                                "Execution approval was cancelled because the run was interrupted; command was not executed",
                            ));
                        }
                        ApprovalStatus::Consumed | ApprovalStatus::Pending => {
                            return Ok(ToolResult::error(
                                &call.id,
                                "Execution approval is no longer valid; command was not executed",
                            ));
                        }
                    }
                }
            }
        }
        if let Some(tool) = self.get(&call.name) {
            tool.execute(&call, session).await
        } else {
            Ok(ToolResult::error(
                &call.id,
                format!("Tool '{}' not found", call.name),
            ))
        }
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_policy_matches_shared_tool_policy_matrix() {
        let policies = [
            ToolPolicy::default(),
            ToolPolicy {
                allow: vec!["*".into()],
                deny: vec![],
            },
            ToolPolicy {
                allow: vec!["*".into()],
                deny: vec!["*".into()],
            },
            ToolPolicy {
                allow: vec!["*".into()],
                deny: vec!["bash".into()],
            },
            ToolPolicy {
                allow: vec!["read".into(), "write".into()],
                deny: vec!["write".into()],
            },
            ToolPolicy {
                allow: vec!["file_*".into()],
                deny: vec![],
            },
            ToolPolicy {
                allow: vec![],
                deny: vec!["file_*".into()],
            },
            ToolPolicy {
                allow: vec!["bash".into()],
                deny: vec!["*".into()],
            },
        ];
        let names = [
            "bash",
            "read",
            "write",
            "file_*",
            "file_read",
            "browser",
            "desktop",
            "unknown",
        ];
        for policy in &policies {
            let mut registry = ToolRegistry::new();
            registry.policy = policy.clone();
            assert_eq!(registry.policy(), policy);
            for name in names {
                assert_eq!(
                    registry.is_allowed(name),
                    name == "skills" || policy.is_allowed(name),
                    "policy {policy:?} name {name}"
                );
            }
        }
        // Literal non-glob semantics: "file_*" never matches "file_read".
        let literal = ToolPolicy {
            allow: vec!["file_*".into()],
            deny: vec![],
        };
        assert!(!literal.is_allowed("file_read"));
        assert!(literal.is_allowed("file_*"));
    }

    #[test]
    fn registry_gates_browser_and_desktop_before_policy() {
        let allow_all = ToolPolicy {
            allow: vec!["*".into()],
            deny: vec![],
        };
        let mut registry = ToolRegistry::new();
        registry.policy = allow_all;
        registry.browser_enabled = false;
        assert!(!registry.is_allowed("browser"));
        assert!(registry.is_allowed("desktop"));
        registry.access = waseemos_config::schema::AgentAccess::Workspace;
        assert!(!registry.is_allowed("desktop"));
        assert!(registry.is_allowed("read"));
    }

    #[test]
    fn configure_installs_exact_tool_policy() {
        let mut registry = ToolRegistry::new();
        let config = waseemos_config::schema::AgentConfig {
            tool_allow: vec!["read".into(), "file_*".into()],
            tool_deny: vec!["read".into()],
            ..Default::default()
        };
        registry.configure(&config, false);
        assert_eq!(
            registry.policy(),
            &ToolPolicy {
                allow: vec!["read".into(), "file_*".into()],
                deny: vec!["read".into()],
            }
        );
        assert!(!registry.is_allowed("read"));
        assert!(registry.is_allowed("file_*"));
        assert!(!registry.is_allowed("file_read"));
        assert!(!registry.is_allowed("bash"));
        assert!(registry.is_allowed("skills"));
    }

    #[test]
    fn sandbox_exec_is_registered_and_respects_the_shared_tool_policy() {
        let workspace = tempfile::tempdir().unwrap();
        let mut registry = ToolRegistry::for_workspace(workspace.path(), false).unwrap();
        assert!(registry
            .definitions()
            .iter()
            .any(|definition| definition.name == "sandbox_exec"));

        let config = waseemos_config::schema::AgentConfig {
            tool_deny: vec!["sandbox_exec".into()],
            ..Default::default()
        };
        registry.configure(&config, false);
        assert!(!registry
            .definitions()
            .iter()
            .any(|definition| definition.name == "sandbox_exec"));
    }
}
