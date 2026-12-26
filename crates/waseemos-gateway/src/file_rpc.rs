//! Authenticated workspace browsing; canonical paths cannot escape the configured root.
use crate::{runtime::GatewayState, workspace_files};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use waseemos_types::WaseemError;
impl GatewayState {
    pub async fn files_rpc(&self, method: &str, params: &Value) -> Result<Value, WaseemError> {
        let root = PathBuf::from(self.settings.snapshot().await.agents.defaults.workspace);
        let path = root.join(params["path"].as_str().unwrap_or(""));
        let method = method.to_string();
        tokio::task::spawn_blocking(move || read_workspace(&method, &root, &path))
            .await
            .map_err(|e| WaseemError::Gateway(e.to_string()))?
    }
}
fn relative(root: &Path, path: &Path) -> Result<String, WaseemError> {
    Ok(path
        .strip_prefix(root)
        .map_err(|e| WaseemError::Config(e.to_string()))?
        .to_string_lossy()
        .replace('\\', "/"))
}
fn read_workspace(method: &str, root: &Path, path: &Path) -> Result<Value, WaseemError> {
    let canonical_root = root.canonicalize()?;
    if method == "files.list" {
        let view = workspace_files::browse(&canonical_root, path).map_err(WaseemError::Config)?;
        let entries = view
            .entries
            .iter()
            .map(|entry| {
                Ok(json!({
                    "name": entry.name,
                    "path": relative(&canonical_root, &entry.path)?,
                    "directory": entry.directory,
                    "bytes": entry.bytes,
                }))
            })
            .collect::<Result<Vec<_>, WaseemError>>()?;
        return Ok(json!({"path":relative(&canonical_root,&view.path)?,"entries":entries}));
    }
    let view = workspace_files::inspect(&canonical_root, path).map_err(WaseemError::Config)?;
    let metadata = std::fs::metadata(path)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if view.image.is_some() {
        let image =
            workspace_files::attachment(&canonical_root, path).map_err(WaseemError::Config)?;
        Ok(json!({
            "kind":"image", "name":image.name, "base64":image.base64,
            "media_type":image.mime, "width":image.width, "height":image.height,
            "bytes":image.bytes,
        }))
    } else {
        Ok(json!({"kind":"text","name":name,"text":view.text,"bytes":metadata.len()}))
    }
}
