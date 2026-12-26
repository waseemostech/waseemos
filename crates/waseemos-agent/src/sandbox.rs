use tokio::process::Command;
use waseemos_types::WaseemError;

pub struct Sandbox;

impl Sandbox {
    /// Check the actual daemon, rather than only the CLI installation.
    pub async fn is_available() -> bool {
        let mut command = Command::new("docker");
        command.args(["info", "--format", "{{.ServerVersion}}"]);
        command.kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        matches!(tokio::time::timeout(std::time::Duration::from_secs(5), command.output()).await, Ok(Ok(output)) if output.status.success())
    }

    /// Run a command inside an isolated Docker container
    pub async fn run_isolated(image: &str, cmd: &str) -> Result<String, WaseemError> {
        if !Self::is_available().await {
            return Err(WaseemError::Agent(
                "Docker is not available for sandboxing".into(),
            ));
        }

        let output = Command::new("docker")
            .arg("run")
            .arg("--rm")
            .arg("--network=none")
            .arg(image)
            .arg("sh")
            .arg("-c")
            .arg(cmd)
            .output()
            .await?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(WaseemError::Agent(format!(
                "Sandbox command failed: {}",
                stderr
            )));
        }

        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}
