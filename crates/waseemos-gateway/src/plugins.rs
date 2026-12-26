//! WorkBuddy-style plugin packs: installable skill bundles with a `plugin.json`
//! manifest, managed under the gateway data directory. Installing copies a
//! real directory tree, enabling/disabling persists the manifest, and enabled
//! packs contribute their skills to the agent system prompt.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use waseemos_types::WaseemError;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}
fn default_version() -> String {
    "0.1.0".into()
}
fn default_enabled() -> bool {
    true
}

pub struct PluginManager {
    root: PathBuf,
}

impl PluginManager {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn validate_name(name: &str) -> Result<(), WaseemError> {
        if name.is_empty()
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(WaseemError::Config(format!(
                "Invalid plugin name '{name}': use 1-64 ASCII letters, digits, '-' or '_'"
            )));
        }
        Ok(())
    }
    fn dir(&self, name: &str) -> Result<PathBuf, WaseemError> {
        Self::validate_name(name)?;
        Ok(self.root.join(name))
    }
    fn read_manifest(dir: &Path) -> Result<PluginManifest, WaseemError> {
        let text = std::fs::read_to_string(dir.join("plugin.json")).map_err(|e| {
            WaseemError::Config(format!(
                "{}: plugin.json missing or unreadable: {e}",
                dir.display()
            ))
        })?;
        let manifest: PluginManifest = serde_json::from_str(&text).map_err(|e| {
            WaseemError::Config(format!("{}: invalid plugin.json: {e}", dir.display()))
        })?;
        Self::validate_name(&manifest.name)?;
        Ok(manifest)
    }
    fn row(dir: &Path) -> Value {
        let path = dir.to_string_lossy().to_string();
        let fallback_name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
            .to_string();
        match Self::read_manifest(dir) {
            Ok(manifest) => match waseemos_agent::skills::load_skills_from_dir(dir) {
                Ok(skills) => json!({
                    "name": manifest.name,
                    "version": manifest.version,
                    "description": manifest.description,
                    "enabled": manifest.enabled,
                    "skills": skills
                        .iter()
                        .map(|skill| json!({"name": skill.name, "description": skill.description}))
                        .collect::<Vec<_>>(),
                    "path": path,
                }),
                Err(error) => json!({
                    "name": manifest.name,
                    "version": manifest.version,
                    "description": manifest.description,
                    "enabled": manifest.enabled,
                    "skills": [],
                    "error": error.to_string(),
                    "path": path,
                }),
            },
            Err(error) => json!({
                "name": fallback_name,
                "version": "",
                "description": "",
                "enabled": false,
                "skills": [],
                "error": error.to_string(),
                "path": path,
            }),
        }
    }
    pub async fn list(&self) -> Result<Value, WaseemError> {
        let root = self.root.clone();
        let plugins = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, WaseemError> {
            if !root.try_exists()? {
                return Ok(Vec::new());
            }
            let mut entries: Vec<_> = std::fs::read_dir(&root)?.collect::<Result<Vec<_>, _>>()?;
            entries.sort_by_key(|entry| entry.file_name());
            Ok(entries
                .into_iter()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| Self::row(&entry.path()))
                .collect())
        })
        .await
        .map_err(|e| WaseemError::Agent(e.to_string()))??;
        Ok(json!({"root": self.root.to_string_lossy(), "plugins": plugins}))
    }
    pub async fn install(&self, source: &str) -> Result<Value, WaseemError> {
        let source = PathBuf::from(source);
        let manifest = Self::read_manifest(&source)?;
        let skills = waseemos_agent::skills::load_skills_from_dir(&source)?;
        if skills.is_empty() {
            return Err(WaseemError::Config(format!(
                "{}: plugin contains no SKILL.md packs",
                source.display()
            )));
        }
        let dest = self.dir(&manifest.name)?;
        if dest.try_exists()? {
            return Err(WaseemError::Config(format!(
                "Plugin '{}' is already installed; remove it first",
                manifest.name
            )));
        }
        let root = self.root.clone();
        let name = manifest.name.clone();
        tokio::task::spawn_blocking(move || -> Result<(), WaseemError> {
            std::fs::create_dir_all(&root)?;
            let destination = root.join(&name);
            if let Err(error) = copy_tree(&source, &destination) {
                // Never leave a half-copied pack behind: it would block every
                // later install with "already installed".
                let _ = std::fs::remove_dir_all(&destination);
                return Err(error);
            }
            Ok(())
        })
        .await
        .map_err(|e| WaseemError::Agent(e.to_string()))??;
        Ok(Self::row(&dest))
    }
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<Value, WaseemError> {
        let dir = self.dir(name)?;
        let mut manifest = Self::read_manifest(&dir)?;
        manifest.enabled = enabled;
        let text = serde_json::to_string_pretty(&manifest)
            .map_err(|e| WaseemError::Config(e.to_string()))?;
        let temporary = dir.join("plugin.json.tmp");
        tokio::fs::write(&temporary, text.as_bytes()).await?;
        tokio::fs::rename(&temporary, dir.join("plugin.json")).await?;
        Ok(Self::row(&dir))
    }
    pub async fn remove(&self, name: &str) -> Result<Value, WaseemError> {
        let dir = self.dir(name)?;
        if !dir.try_exists()? {
            return Err(WaseemError::Config(format!(
                "Plugin '{name}' is not installed"
            )));
        }
        tokio::fs::remove_dir_all(&dir).await?;
        Ok(json!({"removed": name}))
    }
    /// Skills contributed by enabled packs, in deterministic directory order.
    pub async fn enabled_skills(
        &self,
    ) -> Result<Vec<waseemos_agent::skills::SkillDefinition>, WaseemError> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(
            move || -> Result<Vec<waseemos_agent::skills::SkillDefinition>, WaseemError> {
                if !root.try_exists()? {
                    return Ok(Vec::new());
                }
                let mut entries: Vec<_> =
                    std::fs::read_dir(&root)?.collect::<Result<Vec<_>, _>>()?;
                entries.sort_by_key(|entry| entry.file_name());
                let mut skills = Vec::new();
                for entry in entries {
                    let dir = entry.path();
                    if !dir.is_dir() {
                        continue;
                    }
                    let manifest = match Self::read_manifest(&dir) {
                        Ok(manifest) => manifest,
                        Err(_) => continue,
                    };
                    if !manifest.enabled {
                        continue;
                    }
                    // A pack whose skills fail to parse contributes nothing (it is
                    // surfaced as ERROR in `plugins.list`); it must never break
                    // every agent run for unrelated sessions.
                    match waseemos_agent::skills::load_skills_from_dir(&dir) {
                        Ok(pack_skills) => skills.extend(pack_skills),
                        Err(error) => tracing::warn!(
                            plugin = %manifest.name,
                            path = %dir.display(),
                            %error,
                            "Skipping enabled plugin pack with invalid skills"
                        ),
                    }
                }
                Ok(skills)
            },
        )
        .await
        .map_err(|e| WaseemError::Agent(e.to_string()))?
    }
}

/// Recursive copy that never follows symlinks (plugin trees are plain files).
fn copy_tree(source: &Path, dest: &Path) -> Result<(), WaseemError> {
    let mut queue = vec![(source.to_path_buf(), dest.to_path_buf())];
    while let Some((from, to)) = queue.pop() {
        std::fs::create_dir_all(&to)?;
        let mut entries: Vec<_> = std::fs::read_dir(&from)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let kind = entry.file_type()?;
            let target = to.join(entry.file_name());
            if kind.is_symlink() {
                return Err(WaseemError::Config(format!(
                    "{}: symlinks are not allowed in plugin packs",
                    entry.path().display()
                )));
            }
            if kind.is_dir() {
                queue.push((entry.path(), target));
            } else {
                std::fs::copy(entry.path(), target)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_pack(dir: &Path, name: &str, enabled: bool, skill: &str, valid: bool) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            serde_json::json!({"name": name, "enabled": enabled}).to_string(),
        )
        .unwrap();
        let skill_dir = dir.join("skills").join(skill);
        std::fs::create_dir_all(&skill_dir).unwrap();
        let body = if valid {
            format!("---\nname: {skill}\ndescription: |\n  Real skill.\n---\nBody.\n")
        } else {
            "missing frontmatter".to_string()
        };
        std::fs::write(skill_dir.join("SKILL.md"), body).unwrap();
    }

    #[tokio::test]
    async fn enabled_skills_skips_disabled_and_malformed_packs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("plugins");
        write_pack(&root.join("a-good"), "a-good", true, "alpha", true);
        write_pack(&root.join("b-broken"), "b-broken", true, "beta", false);
        write_pack(&root.join("c-disabled"), "c-disabled", false, "gamma", true);
        let manager = PluginManager::new(root.clone());
        let skills = manager.enabled_skills().await.unwrap();
        assert_eq!(
            skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha"]
        );
        // The broken pack is still reported as ERROR in the catalog.
        let catalog = manager.list().await.unwrap();
        let broken = catalog["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "b-broken")
            .unwrap();
        assert!(broken["error"].as_str().is_some(), "{broken}");
        assert_eq!(broken["enabled"], true);
    }

    #[tokio::test]
    async fn failed_install_removes_partial_destination() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        write_pack(&source, "partial", true, "alpha", true);
        // A symlink passes skill parsing (loader skips symlinks) but the copy
        // step rejects it after the destination directory already exists.
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(dir.path(), source.join("linked"));
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(dir.path(), source.join("linked"));
        if linked.is_err() {
            // Windows without symlink privilege cannot build this fixture.
            return;
        }
        let manager = PluginManager::new(dir.path().join("plugins"));
        let error = manager
            .install(&source.to_string_lossy())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("symlink"), "{error}");
        assert!(!dir.path().join("plugins/partial").exists());
        // A clean reinstall afterwards is not blocked by leftovers.
        #[cfg(windows)]
        std::fs::remove_dir(source.join("linked")).unwrap();
        #[cfg(unix)]
        std::fs::remove_file(source.join("linked")).unwrap();
        let row = manager.install(&source.to_string_lossy()).await.unwrap();
        assert_eq!(row["name"], "partial");
    }
}
