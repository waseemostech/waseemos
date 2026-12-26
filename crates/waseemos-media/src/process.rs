//! Bounded, timeout-enforced subprocess execution shared by media helpers.
//!
//! Every FFmpeg/ffprobe/whisper invocation in this crate goes through
//! [`run_with_timeout`], which:
//! - spawns the child with `kill_on_drop(true)` so a dropped future (cancelled
//!   agent run, client disconnect) never leaves a media process running;
//! - enforces a wall-clock timeout, killing the child and reaping it on expiry;
//! - drains stdout and stderr concurrently with bounded memory (stdout keeps a
//!   bounded head, stderr keeps a bounded tail) so pipes can never deadlock;
//! - surfaces the bounded stderr tail on non-zero exit codes so errors are
//!   actionable.

use std::process::Stdio;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// Maximum bytes of stdout retained (first bytes; the rest is drained).
pub const MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum bytes of stderr retained (the tail, where the real error is).
pub const MAX_STDERR_TAIL_BYTES: usize = 4 * 1024;
/// Default per-command timeout for media operations.
pub const DEFAULT_TIMEOUT_SECS: u64 = 300;
/// Hard upper bound accepted for any configured timeout.
pub const MAX_TIMEOUT_SECS: u64 = 3600;

/// Subprocess failures with actionable context.
#[derive(Error, Debug)]
pub enum ProcessError {
    #[error("failed to start {program}: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },

    #[error("{program} timed out after {timeout_secs}s and was killed")]
    Timeout { program: String, timeout_secs: u64 },

    #[error("{program} exited with {status}: {stderr}")]
    Failed {
        program: String,
        status: String,
        stderr: String,
    },
}

/// Result of a successful subprocess run.
#[derive(Debug, Clone)]
pub struct ProcessOutput {
    /// Bounded head of stdout.
    pub stdout: Vec<u8>,
    /// Bounded tail of stderr (empty when nothing was written).
    pub stderr_tail: String,
    /// True when stdout exceeded [`MAX_STDOUT_BYTES`] and was truncated.
    pub stdout_truncated: bool,
}

/// Media executable locations and per-command timeout.
#[derive(Debug, Clone)]
pub struct MediaBinaries {
    /// FFmpeg executable name or path.
    pub ffmpeg: String,
    /// ffprobe executable name or path.
    pub ffprobe: String,
    /// Wall-clock timeout applied to every invocation.
    pub timeout: Duration,
}

impl Default for MediaBinaries {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".to_string(),
            ffprobe: "ffprobe".to_string(),
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

impl MediaBinaries {
    /// Build binaries config from user-supplied timeout seconds (`1..=3600`).
    pub fn with_timeout_secs(
        ffmpeg: impl Into<String>,
        ffprobe: impl Into<String>,
        timeout_secs: u64,
    ) -> Result<Self, String> {
        if !(1..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
            return Err(format!(
                "timeout_secs must be between 1 and {MAX_TIMEOUT_SECS} (got {timeout_secs})"
            ));
        }
        Ok(Self {
            ffmpeg: ffmpeg.into(),
            ffprobe: ffprobe.into(),
            timeout: Duration::from_secs(timeout_secs),
        })
    }
}

async fn read_head<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = limit.saturating_sub(kept.len());
                if room == 0 {
                    truncated = true;
                    continue;
                }
                let take = room.min(n);
                kept.extend_from_slice(&buf[..take]);
                if take < n {
                    truncated = true;
                }
            }
        }
    }
    (kept, truncated)
}

async fn read_tail<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> Vec<u8> {
    let mut tail: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > limit {
                    let cut = tail.len() - limit;
                    tail.drain(..cut);
                }
            }
        }
    }
    tail
}

/// Run `program` with `args` under a wall-clock timeout and bounded output.
pub async fn run_with_timeout(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<ProcessOutput, ProcessError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|source| ProcessError::Spawn {
        program: program.to_string(),
        source,
    })?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        match stdout_pipe {
            Some(pipe) => read_head(pipe, MAX_STDOUT_BYTES).await,
            None => (Vec::new(), false),
        }
    });
    let stderr_task = tokio::spawn(async move {
        match stderr_pipe {
            Some(pipe) => read_tail(pipe, MAX_STDERR_TAIL_BYTES).await,
            None => Vec::new(),
        }
    });

    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(source)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(ProcessError::Spawn {
                program: program.to_string(),
                source,
            });
        }
        Err(_) => {
            // Kill the whole process tree on Windows (a configured wrapper
            // script can spawn children such as powershell/ffmpeg); run the
            // tree kill before the direct child dies so parent links exist.
            #[cfg(windows)]
            if let Some(pid) = child.id() {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    Command::new("taskkill")
                        .args(["/PID", &pid.to_string(), "/T", "/F"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status(),
                )
                .await;
            }
            let _ = child.start_kill();
            // Reap the killed child so no zombie remains; bounded wait.
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(ProcessError::Timeout {
                program: program.to_string(),
                timeout_secs: timeout.as_secs(),
            });
        }
    };

    let (stdout, stdout_truncated) = stdout_task.await.unwrap_or((Vec::new(), false));
    let stderr_bytes = stderr_task.await.unwrap_or_default();
    let stderr_tail = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    if !status.success() {
        let detail = if stderr_tail.is_empty() {
            "no stderr output".to_string()
        } else {
            stderr_tail
        };
        return Err(ProcessError::Failed {
            program: program.to_string(),
            status: status.to_string(),
            stderr: detail,
        });
    }

    Ok(ProcessOutput {
        stdout,
        stderr_tail,
        stdout_truncated,
    })
}

/// Convert owned argument strings into the `&[String]` form the runner expects.
pub fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn timeout_kills_child_and_reports_program() {
        // `ping -n 30 127.0.0.1` sleeps ~30s as a direct child process; the
        // timeout must fire fast and kill it so its pipes close promptly.
        #[cfg(windows)]
        let (program, args) = ("ping", args(&["-n", "30", "127.0.0.1"]));
        #[cfg(not(windows))]
        let (program, args) = ("sleep", args(&["30"]));
        let started = std::time::Instant::now();
        let error = run_with_timeout(program, &args, Duration::from_secs(1))
            .await
            .expect_err("sleeping child must time out");
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(matches!(error, ProcessError::Timeout { .. }), "{error}");
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    #[tokio::test]
    async fn failure_keeps_bounded_stderr_tail() {
        #[cfg(windows)]
        let (program, args) = (
            "cmd",
            args(&[
                "/C",
                "echo first-line 1>&2 & echo specific-marker 1>&2 & exit /B 3",
            ]),
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sh",
            args(&[
                "-c",
                "echo first-line >&2; echo specific-marker >&2; exit 3",
            ]),
        );
        let error = run_with_timeout(program, &args, Duration::from_secs(10))
            .await
            .expect_err("non-zero exit must fail");
        let text = error.to_string();
        assert!(text.contains("specific-marker"), "{text}");
        assert!(text.contains("first-line"), "{text}");
    }

    #[tokio::test]
    async fn timeout_secs_is_validated() {
        assert!(MediaBinaries::with_timeout_secs("ffmpeg", "ffprobe", 0).is_err());
        assert!(
            MediaBinaries::with_timeout_secs("ffmpeg", "ffprobe", MAX_TIMEOUT_SECS + 1).is_err()
        );
        let ok = MediaBinaries::with_timeout_secs("ffmpeg", "ffprobe", 30).unwrap();
        assert_eq!(ok.timeout, Duration::from_secs(30));
    }
}
