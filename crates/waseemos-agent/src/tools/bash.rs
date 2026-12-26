//! Native shell execution with enforced timeout and exit-status reporting.
use super::{process_tree::ProcessTreeGuard, AgentTool};
use async_trait::async_trait;
use serde_json::json;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};
pub struct BashTool;
pub(crate) fn shell_command(script: &str) -> Command {
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        // Own process group so timeout/Drop can terminate shell + descendants.
        c.as_std_mut().process_group(0);
        c
    };
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command.kill_on_drop(true);
    command
}
#[async_trait]
impl AgentTool for BashTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition{name:"exec".into(),description:"Execute a native shell command with an enforced timeout (native PowerShell on Windows, sh elsewhere). Nonzero exits are reported as errors. Timeout and cancellation terminate the entire process tree (Unix process group / Windows kill-on-close Job Object); a descendant that daemonizes via setsid on Unix can escape the group.".into(),input_schema:json!({"type":"object","properties":{"command":{"type":"string"},"timeout_ms":{"type":"integer","minimum":1,"maximum":120000},"cwd":{"type":"string"},"approval_id":{"type":"string"}},"required":["command"]})}
    }
    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let Some(script) = call.input["command"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        else {
            return Ok(ToolResult::error(&call.id, "command is required"));
        };
        let timeout = match call.input.get("timeout_ms") {
            Some(value) => match value.as_u64() {
                Some(value) if (1..=120000).contains(&value) => value,
                _ => {
                    return Ok(ToolResult::error(
                        &call.id,
                        "timeout_ms must be between 1 and 120000",
                    ))
                }
            },
            None => 120000,
        };
        let mut command = shell_command(script);
        if let Some(cwd) = call.input["cwd"].as_str() {
            command.current_dir(cwd);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return Ok(ToolResult::error(&call.id, error.to_string())),
        };
        // Attach tree guard immediately; fail honestly if kernel cleanup cannot
        // be guaranteed instead of silently killing only the direct shell.
        let mut tree = match ProcessTreeGuard::attach(&child) {
            Ok(guard) => guard,
            Err(error) => {
                let _ = child.kill().await;
                return Ok(ToolResult::error(
                    &call.id,
                    format!("Process tree cleanup unavailable: {error}"),
                ));
            }
        };
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| WaseemError::Agent("stdout pipe unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| WaseemError::Agent("stderr pipe unavailable".into()))?;
        let output = tokio::time::timeout(std::time::Duration::from_millis(timeout), async {
            tokio::try_join!(child.wait(), bounded_output(stdout), bounded_output(stderr))
        })
        .await;
        let (status, (stdout_bytes, stdout_truncated), (stderr_bytes, stderr_truncated)) =
            match output {
                Ok(Ok(output)) => output,
                Ok(Err(error)) => {
                    tree.kill_all();
                    let _ = child.kill().await;
                    return Ok(ToolResult::error(&call.id, error.to_string()));
                }
                Err(_) => {
                    tree.kill_all();
                    let _ = child.kill().await;
                    return Ok(ToolResult::error(
                        &call.id,
                        format!("Command timed out after {timeout} ms"),
                    ));
                }
            };
        // Drop the tree guard after the shell exits so any descendants left in
        // the background are terminated too.
        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let text = format!(
            "exit_code: {}\nstdout:\n{}\nstderr:\n{}{}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".into()),
            stdout,
            stderr,
            if stdout_truncated || stderr_truncated {
                "\n[output truncated]"
            } else {
                ""
            }
        );
        if status.success() {
            Ok(ToolResult::success(&call.id, text))
        } else {
            Ok(ToolResult::error(&call.id, text))
        }
    }
}
/// Drain both pipes to avoid child deadlocks, retaining at most 128 KiB each.
async fn bounded_output(mut reader: impl AsyncRead + Unpin) -> std::io::Result<(Vec<u8>, bool)> {
    const LIMIT: usize = 128 * 1024;
    let mut result = Vec::new();
    let mut truncated = false;
    let mut buffer = [0; 8192];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        let retain = count.min(LIMIT - result.len());
        result.extend_from_slice(&buffer[..retain]);
        truncated |= retain < count;
    }
    Ok((result, truncated))
}
#[cfg(test)]
mod tests {
    use super::*;
    use waseemos_types::{channel::ChannelKind, session::SessionKey};
    #[tokio::test]
    async fn nonzero_exit_is_an_error() {
        let call = ToolCall {
            thought_signature: None,
            id: "exit".into(),
            name: "exec".into(),
            input: json!({"command":"exit 7"}),
        };
        let result = BashTool
            .execute(
                &call,
                &mut SessionState::new(SessionKey::main(ChannelKind::Cli, "test")),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert!(result.content.contains("7"));
    }
    #[tokio::test]
    async fn enforces_requested_timeout() {
        let script = if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        };
        let call = ToolCall {
            thought_signature: None,
            id: "timeout".into(),
            name: "exec".into(),
            input: json!({"command":script,"timeout_ms":20}),
        };
        let result = BashTool
            .execute(
                &call,
                &mut SessionState::new(SessionKey::main(ChannelKind::Cli, "test")),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert!(result.content.contains("timed out"));
    }
}
