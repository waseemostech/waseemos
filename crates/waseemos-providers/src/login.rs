//! Delegate account login to the installed official Codex client; never read/export its tokens.
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::process::Command;
pub fn codex_executable() -> PathBuf {
    if let Some(path) = waseemos_config::env_compat::var_os("WASEEMOS_CODEX_PATH") {
        return path.into();
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let directory = PathBuf::from(local).join("OpenAI/Codex/bin");
        if let Ok(entries) = std::fs::read_dir(directory) {
            let mut paths: Vec<_> = entries
                .flatten()
                .map(|entry| entry.path().join("codex.exe"))
                .filter(|path| path.is_file())
                .collect();
            paths.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
            if let Some(path) = paths.pop() {
                return path;
            }
        }
    }
    PathBuf::from("codex")
}
pub fn command() -> Command {
    let mut command = Command::new(codex_executable());
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
}
pub async fn status() -> Result<String, String> {
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        command()
            .args(["login", "status"])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "Codex login status timed out")?
    .map_err(|e| format!("Install the official Codex CLI or set WASEEMOS_CODEX_PATH: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(text.trim().chars().take(200).collect())
    } else {
        Err("Codex CLI is installed but is not signed in. Run 'codex login' or start browser sign-in from WaseemOS (TUI F11 or Web UI Codex panel).".into())
    }
}
pub async fn login() -> Result<String, String> {
    if let Ok(status) = status().await {
        return Ok(status);
    }
    let exit = tokio::time::timeout(
        Duration::from_secs(600),
        command()
            .arg("login")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    )
    .await
    .map_err(|_| "Codex browser login timed out after 10 minutes")?
    .map_err(|e| format!("Official Codex login could not start: {e}"))?;
    if !exit.success() {
        return Err(format!(
            "Official Codex login exited with {exit}. Complete account sign-in in your browser."
        ));
    }
    status().await
}
