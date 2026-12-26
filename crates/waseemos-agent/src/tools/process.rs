//! Session-owned background commands with bounded, readable stdout and stderr.
use super::{process_tree::ProcessTreeGuard, AgentTool};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    process::ExitStatus,
    sync::{Arc, Mutex as StdMutex},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::Mutex,
    task::JoinHandle,
};
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    total: u64,
    error: Option<String>,
}
struct ManagedProcess {
    owner: String,
    child: tokio::process::Child,
    tree: ProcessTreeGuard,
    status: Option<ExitStatus>,
    stdout: Arc<StdMutex<Output>>,
    stderr: Arc<StdMutex<Output>>,
    readers: Vec<JoinHandle<()>>,
}
impl Drop for ManagedProcess {
    fn drop(&mut self) {
        for task in &self.readers {
            task.abort();
        }
    }
}
pub struct ProcessTool {
    processes: Mutex<HashMap<String, ManagedProcess>>,
}
impl ProcessTool {
    pub fn new() -> Self {
        Self {
            processes: Mutex::new(HashMap::new()),
        }
    }
}
impl Default for ProcessTool {
    fn default() -> Self {
        Self::new()
    }
}
fn capture(
    mut pipe: impl AsyncRead + Unpin + Send + 'static,
    output: Arc<StdMutex<Output>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buffer = [0u8; 8192];
        loop {
            match pipe.read(&mut buffer).await {
                Ok(0) => break,
                Ok(n) => {
                    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
                    output.total = output.total.saturating_add(n as u64);
                    output.bytes.extend_from_slice(&buffer[..n]);
                    let discard = output.bytes.len().saturating_sub(128 * 1024);
                    if discard > 0 {
                        output.bytes.drain(..discard);
                    }
                }
                Err(e) => {
                    output.lock().unwrap_or_else(|e| e.into_inner()).error = Some(e.to_string());
                    break;
                }
            }
        }
    })
}
fn output(value: &StdMutex<Output>) -> Value {
    let value = value.lock().unwrap_or_else(|e| e.into_inner());
    json!({"text":String::from_utf8_lossy(&value.bytes),"total_bytes":value.total,"truncated":value.total>value.bytes.len() as u64,"read_error":value.error})
}
fn snapshot(id: &str, process: &mut ManagedProcess) -> Result<Value, WaseemError> {
    if process.status.is_none() {
        process.status = process.child.try_wait()?;
    }
    Ok(
        json!({"id":id,"pid":process.child.id(),"state":if process.status.is_some(){"exited"}else{"running"},"exit_code":process.status.and_then(|s|s.code()),"success":process.status.map(|s|s.success()),"output_complete":process.readers.iter().all(JoinHandle::is_finished),"stdout":output(&process.stdout),"stderr":output(&process.stderr)}),
    )
}
#[async_trait]
impl AgentTool for ProcessTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition{name:"process".into(),description:"Start, poll, list, stop or forget this session's native background commands. Poll returns real exit status and the latest 128 KiB per output stream. Completed jobs remain available until forgotten; maximum 32 jobs per session. Stop, forget of a running job, and tool teardown terminate the whole process tree (Unix process group / Windows kill-on-close Job Object); descendants that daemonize via setsid on Unix can escape the group.".into(),input_schema:json!({"type":"object","properties":{"action":{"enum":["start","poll","list","stop","forget"]},"command":{"type":"string"},"cwd":{"type":"string"},"approval_id":{"type":"string"},"id":{"type":"string"}},"required":["action"]})}
    }
    async fn execute(
        &self,
        call: &ToolCall,
        session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let owner = session.key.canonical();
        let mut processes = self.processes.lock().await;
        let result = match call.input["action"].as_str().unwrap_or("") {
            "start" => {
                let Some(command) = call.input["command"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                else {
                    return Ok(ToolResult::error(&call.id, "command is required"));
                };
                if processes.values().filter(|p| p.owner == owner).count() >= 32
                    || processes.len() >= 128
                {
                    return Ok(ToolResult::error(
                        &call.id,
                        "Process limit reached; forget completed jobs first",
                    ));
                }
                let mut command = super::bash::shell_command(command);
                command
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                if let Some(cwd) = call.input["cwd"].as_str() {
                    command.current_dir(cwd);
                }
                let mut child = command.spawn()?;
                let tree = match ProcessTreeGuard::attach(&child) {
                    Ok(guard) => guard,
                    Err(error) => {
                        let _ = child.kill().await;
                        return Ok(ToolResult::error(
                            &call.id,
                            format!("Process tree cleanup unavailable: {error}"),
                        ));
                    }
                };
                let stdout = Arc::new(StdMutex::new(Output::default()));
                let stderr = Arc::new(StdMutex::new(Output::default()));
                let readers = vec![
                    capture(
                        child
                            .stdout
                            .take()
                            .ok_or_else(|| WaseemError::Agent("stdout unavailable".into()))?,
                        stdout.clone(),
                    ),
                    capture(
                        child
                            .stderr
                            .take()
                            .ok_or_else(|| WaseemError::Agent("stderr unavailable".into()))?,
                        stderr.clone(),
                    ),
                ];
                let id = format!("proc-{}", uuid::Uuid::new_v4());
                let mut process = ManagedProcess {
                    owner,
                    child,
                    tree,
                    status: None,
                    stdout,
                    stderr,
                    readers,
                };
                let value = snapshot(&id, &mut process)?;
                processes.insert(id, process);
                value
            }
            "list" => {
                let mut ids: Vec<_> = processes
                    .iter()
                    .filter(|(_, p)| p.owner == owner)
                    .map(|(id, _)| id.clone())
                    .collect();
                ids.sort();
                let mut values = Vec::new();
                for id in ids {
                    values.push(snapshot(
                        &id,
                        processes.get_mut(&id).expect("existing process"),
                    )?);
                }
                json!({"processes":values})
            }
            action @ ("poll" | "stop" | "forget") => {
                let id = call.input["id"].as_str().unwrap_or("");
                let Some(process) = processes.get_mut(id).filter(|p| p.owner == owner) else {
                    return Ok(ToolResult::error(
                        &call.id,
                        "Process not found in this session",
                    ));
                };
                let mut value = snapshot(id, process)?;
                if action == "stop" && process.status.is_none() {
                    process.tree.kill_all();
                    process.child.kill().await?;
                    process.status = Some(process.child.wait().await?);
                    value = snapshot(id, process)?;
                }
                if action == "forget" {
                    if process.status.is_none() {
                        return Ok(ToolResult::error(
                            &call.id,
                            "Stop the process before forgetting it",
                        ));
                    }
                    processes.remove(id);
                    value = json!({"forgotten":id});
                }
                value
            }
            _ => {
                return Ok(ToolResult::error(
                    &call.id,
                    "Use start, poll, list, stop or forget",
                ))
            }
        };
        if result["success"] == false && call.input["action"] != "stop" {
            Ok(ToolResult::error(&call.id, result.to_string()))
        } else {
            Ok(ToolResult::success(&call.id, result.to_string()))
        }
    }
}
