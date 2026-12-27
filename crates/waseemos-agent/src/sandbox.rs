//! Docker-backed, resource-limited command execution for agent tools.
use std::{path::Path, process::Stdio, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};
use uuid::Uuid;
use waseemos_types::WaseemError;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OUTPUT: usize = 128 * 1024;
const MAX_MEMORY: &str = "256m";
const MAX_CPUS: &str = "1.0";
const MAX_PIDS: &str = "128";
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Sandbox;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

impl SandboxOutput {
    pub fn format_for_tool(&self) -> String {
        format!(
            "exit_code: {}\nstdout:\n{}\nstderr:\n{}{}",
            self.exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "signal".into()),
            self.stdout,
            self.stderr,
            if self.stdout_truncated || self.stderr_truncated {
                "\n[output truncated]"
            } else {
                ""
            }
        )
    }
}

impl Sandbox {
    /// Return true only when the Docker daemon answers a bounded health probe.
    pub async fn is_available() -> bool {
        let mut command = Command::new("docker");
        command
            .args(["info", "--format", "{{.ServerVersion}}"])
            .kill_on_drop(true)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_windows(&mut command);

        matches!(
            timeout(Duration::from_secs(5), command.status()).await,
            Ok(Ok(status)) if status.success()
        )
    }

    /// Compatibility wrapper returning stdout only and treating a nonzero exit as an error.
    pub async fn run_isolated(image: &str, cmd: &str) -> Result<String, WaseemError> {
        Self::run_with_timeout(image, cmd, DEFAULT_TIMEOUT).await
    }

    /// Compatibility wrapper returning stdout only and treating a nonzero exit as an error.
    pub async fn run_with_timeout(
        image: &str,
        cmd: &str,
        execution_timeout: Duration,
    ) -> Result<String, WaseemError> {
        let output = Self::execute_with_timeout(image, cmd, execution_timeout, None).await?;
        if output.exit_code != Some(0) {
            return Err(WaseemError::Agent(format!(
                "Sandbox command failed with status {:?}: {}{}",
                output.exit_code,
                output.stderr,
                if output.stderr_truncated {
                    "\n[stderr truncated]"
                } else {
                    ""
                }
            )));
        }
        Ok(format!(
            "{}{}",
            output.stdout,
            if output.stdout_truncated {
                "\n[stdout truncated]"
            } else {
                ""
            }
        ))
    }

    /// Run a command in an ephemeral container and optionally expose only one workspace.
    pub async fn execute_with_timeout(
        image: &str,
        cmd: &str,
        execution_timeout: Duration,
        workspace: Option<&Path>,
    ) -> Result<SandboxOutput, WaseemError> {
        validate_request(image, cmd, execution_timeout, workspace)?;
        let started = std::time::Instant::now();
        let available = timeout(execution_timeout, Self::is_available())
            .await
            .map_err(|_| {
                WaseemError::Agent(format!(
                    "Sandbox timed out after {} ms while checking Docker",
                    execution_timeout.as_millis()
                ))
            })?;
        if !available {
            return Err(WaseemError::Agent(
                "Docker daemon is unavailable; start Docker and retry sandbox_exec".into(),
            ));
        }
        let remaining_timeout = execution_timeout.saturating_sub(started.elapsed());
        if remaining_timeout.is_zero() {
            return Err(WaseemError::Agent(format!(
                "Sandbox timed out after {} ms while checking Docker",
                execution_timeout.as_millis()
            )));
        }

        let container_name = format!("waseemos-sandbox-{}", Uuid::new_v4());
        let mut cleanup = ContainerCleanup::new(container_name.clone());
        let mut command = Command::new("docker");
        command
            .args(run_args(&container_name, image, cmd, workspace))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        configure_windows(&mut command);

        let mut child = command
            .spawn()
            .map_err(|error| WaseemError::Agent(format!("Sandbox spawn failed: {error}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| WaseemError::Agent("Sandbox stdout pipe unavailable".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| WaseemError::Agent("Sandbox stderr pipe unavailable".into()))?;

        let execution = timeout(remaining_timeout, async {
            tokio::try_join!(
                child.wait(),
                read_bounded(stdout, MAX_OUTPUT),
                read_bounded(stderr, MAX_OUTPUT)
            )
        })
        .await;

        let (status, (stdout, stdout_truncated), (stderr, stderr_truncated)) = match execution {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => {
                terminate_and_cleanup(&mut child, &container_name).await;
                cleanup.disarm();
                return Err(WaseemError::Agent(format!(
                    "Sandbox execution failed: {error}"
                )));
            }
            Err(_) => {
                terminate_and_cleanup(&mut child, &container_name).await;
                cleanup.disarm();
                return Err(WaseemError::Agent(format!(
                    "Sandbox execution timed out after {} ms",
                    execution_timeout.as_millis()
                )));
            }
        };

        // `--rm` handles normal exit; the RAII guard remains armed until that
        // exit has been observed so cancellation still schedules `docker rm -f`.
        cleanup.disarm();
        Ok(SandboxOutput {
            exit_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            stdout_truncated,
            stderr_truncated,
        })
    }
}

fn validate_request(
    image: &str,
    cmd: &str,
    execution_timeout: Duration,
    workspace: Option<&Path>,
) -> Result<(), WaseemError> {
    if image.trim().is_empty() || image.starts_with('-') || image.chars().any(char::is_whitespace) {
        return Err(WaseemError::Agent("Invalid sandbox image reference".into()));
    }
    if cmd.trim().is_empty() {
        return Err(WaseemError::Agent("Sandbox command is empty".into()));
    }
    if execution_timeout.is_zero() {
        return Err(WaseemError::Agent(
            "Sandbox timeout must be greater than zero".into(),
        ));
    }
    if let Some(workspace) = workspace {
        if !workspace.is_absolute() || !workspace.is_dir() {
            return Err(WaseemError::Agent(
                "Sandbox workspace must be an existing absolute directory".into(),
            ));
        }
        if workspace.to_string_lossy().contains(',') {
            return Err(WaseemError::Agent(
                "Sandbox workspace path cannot contain a comma".into(),
            ));
        }
    }
    Ok(())
}

fn run_args(name: &str, image: &str, cmd: &str, workspace: Option<&Path>) -> Vec<String> {
    let mut args = vec![
        "run".into(),
        "--rm".into(),
        "--pull=never".into(),
        "--name".into(),
        name.into(),
        "--network=none".into(),
        "--read-only".into(),
        "--tmpfs".into(),
        "/tmp:rw,noexec,nosuid,size=64m,uid=65534,gid=65534,mode=1777".into(),
        format!("--memory={MAX_MEMORY}"),
        format!("--memory-swap={MAX_MEMORY}"),
        format!("--cpus={MAX_CPUS}"),
        format!("--pids-limit={MAX_PIDS}"),
        "--cap-drop=ALL".into(),
        "--security-opt=no-new-privileges:true".into(),
        format!("--user={}", container_user(workspace)),
        "--ipc=private".into(),
        "--log-driver=none".into(),
        "--init".into(),
        "--stop-timeout=1".into(),
    ];
    if let Some(workspace) = workspace {
        args.push("--mount".into());
        args.push(format!(
            "type=bind,source={},target=/workspace",
            workspace.display()
        ));
        args.push("--workdir=/workspace".into());
    }
    args.extend([
        "--entrypoint=/bin/sh".into(),
        image.into(),
        "-c".into(),
        cmd.into(),
    ]);
    args
}

#[cfg(unix)]
fn container_user(workspace: Option<&Path>) -> String {
    if let Some(workspace) = workspace {
        use std::os::unix::fs::MetadataExt;
        if let Ok(metadata) = workspace.metadata() {
            return format!("{}:{}", metadata.uid(), metadata.gid());
        }
    }
    "65534:65534".into()
}

#[cfg(windows)]
fn container_user(_workspace: Option<&Path>) -> String {
    // Docker Desktop's Windows bind mounts are mediated by its Linux VM;
    // root there is not Windows administrator access. Keep all capabilities
    // dropped and scope the only host mount to the selected workspace.
    "0:0".into()
}

#[cfg(not(any(unix, windows)))]
fn container_user(_workspace: Option<&Path>) -> String {
    "65534:65534".into()
}

async fn read_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::with_capacity(limit.min(8192));
    let mut truncated = false;
    let mut buffer = [0u8; 8192];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        let remaining = limit.saturating_sub(output.len());
        let accepted = count.min(remaining);
        output.extend_from_slice(&buffer[..accepted]);
        truncated |= accepted < count;
    }
    Ok((output, truncated))
}

async fn terminate_and_cleanup(child: &mut tokio::process::Child, name: &str) {
    let _ = child.kill().await;
    let _ = child.wait().await;
    cleanup_container(name).await;
}

async fn cleanup_container(name: &str) {
    let mut command = Command::new("docker");
    command
        .args(["rm", "-f", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    configure_windows(&mut command);
    let _ = timeout(CLEANUP_TIMEOUT, command.status()).await;
}

struct ContainerCleanup {
    name: String,
    armed: bool,
}

impl ContainerCleanup {
    fn new(name: String) -> Self {
        Self { name, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ContainerCleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let name = self.name.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                // The first remove stops a running container. The second catches
                // a create request that raced with cancellation of `docker run`.
                cleanup_container(&name).await;
                tokio::time::sleep(Duration::from_millis(250)).await;
                cleanup_container(&name).await;
            });
        }
    }
}

fn configure_windows(command: &mut Command) {
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_arguments_are_locked_to_local_hardened_workspace_execution() {
        let args = run_args(
            "waseemos-sandbox-test",
            "local-test:latest",
            "printf ok",
            Some(Path::new("/tmp/workspace")),
        );
        for required in [
            "--pull=never",
            "--network=none",
            "--read-only",
            "--memory=256m",
            "--memory-swap=256m",
            "--cpus=1.0",
            "--pids-limit=128",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges:true",
            "--log-driver=none",
            "--workdir=/workspace",
        ] {
            assert!(args.iter().any(|arg| arg == required), "missing {required}");
        }
        assert!(args.iter().any(|arg| arg.starts_with("--user=")));
        assert!(args
            .iter()
            .any(|arg| arg == "type=bind,source=/tmp/workspace,target=/workspace"));
        assert!(args.windows(4).any(|args| args
            == [
                "--entrypoint=/bin/sh",
                "local-test:latest",
                "-c",
                "printf ok"
            ]));
    }

    #[test]
    fn rejects_invalid_inputs_before_starting_docker() {
        assert!(validate_request("-invalid", "true", Duration::from_secs(1), None).is_err());
        assert!(validate_request("alpine:3", " ", Duration::from_secs(1), None).is_err());
        assert!(validate_request("alpine:3", "true", Duration::ZERO, None).is_err());
        assert!(validate_request("bad image", "true", Duration::from_secs(1), None).is_err());
    }

    #[test]
    fn output_format_reports_exit_status_and_truncation() {
        let output = SandboxOutput {
            exit_code: Some(0),
            stdout: "ok".into(),
            stderr: String::new(),
            stdout_truncated: true,
            stderr_truncated: false,
        };
        assert!(output.format_for_tool().contains("[output truncated]"));
        assert!(output.format_for_tool().contains("exit_code: 0"));
    }

    #[tokio::test]
    async fn output_reader_caps_memory_and_drains_the_remaining_stream() {
        use tokio::io::AsyncWriteExt;

        let (mut writer, reader) = tokio::io::duplex(16);
        writer.write_all(b"0123456789").await.unwrap();
        drop(writer);
        let (output, truncated) = read_bounded(reader, 4).await.unwrap();
        assert_eq!(output, b"0123");
        assert!(truncated);
    }
}
