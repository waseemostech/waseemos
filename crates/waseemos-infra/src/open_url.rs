//! Open a validated HTTP(S) address through the operating system, without shell interpolation.
use std::time::Duration;
pub async fn open(url: &str) -> Result<(), waseemos_types::WaseemError> {
    let parsed =
        reqwest::Url::parse(url).map_err(|e| waseemos_types::WaseemError::Config(e.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(waseemos_types::WaseemError::Config(
            "Only HTTP(S) browser URLs are supported".into(),
        ));
    }
    #[cfg(windows)]
    let mut command = {
        let mut command = tokio::process::Command::new("rundll32.exe");
        command.args(["url.dll,FileProtocolHandler", url]);
        command.creation_flags(0x08000000);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = tokio::process::Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = tokio::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    let status = tokio::time::timeout(
        Duration::from_secs(10),
        command
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status(),
    )
    .await
    .map_err(|_| waseemos_types::WaseemError::Config("Browser launch timed out".into()))??;
    if !status.success() {
        return Err(waseemos_types::WaseemError::Config(format!(
            "System browser launcher failed: {status}"
        )));
    }
    Ok(())
}
