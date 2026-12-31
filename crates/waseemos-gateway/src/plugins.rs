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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_commit: Option<String>,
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

/// A plugin pack compiled into the binary (see `build.rs`): relative file path
/// and raw bytes for every file of the pack.
pub struct BundledPlugin {
    pub name: &'static str,
    pub files: &'static [(&'static str, &'static [u8])],
}

include!(concat!(env!("OUT_DIR"), "/bundled_plugins.rs"));

/// Extract `name` and `description` from a `SKILL.md` YAML frontmatter block.
fn skill_frontmatter(text: &str) -> Option<(String, String)> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut name = None;
    let mut description = None;
    for line in lines {
        let line = line.trim_end();
        if line.trim() == "---" {
            break;
        }
        if let Some(value) = line.strip_prefix("name:") {
            name = Some(value.trim().trim_matches('"').to_owned());
        } else if let Some(value) = line.strip_prefix("description:") {
            description = Some(value.trim().trim_matches('"').to_owned());
        }
    }
    Some((name?, description.unwrap_or_default()))
}

impl PluginManager {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn bundled(name: &str) -> Option<&'static BundledPlugin> {
        BUNDLED_PLUGINS.iter().find(|pack| pack.name == name)
    }
    /// One-click installable catalog: every pack embedded in this build with
    /// its manifest, skills and current installed/enabled state.
    pub async fn catalog(&self) -> Value {
        let mut packs = Vec::new();
        for pack in BUNDLED_PLUGINS {
            let manifest: Option<PluginManifest> = pack
                .files
                .iter()
                .find(|(path, _)| *path == "plugin.json")
                .and_then(|(_, bytes)| serde_json::from_slice(bytes).ok());
            let Some(manifest) = manifest else {
                continue;
            };
            let skills: Vec<Value> = pack
                .files
                .iter()
                .filter(|(path, _)| path.ends_with("/SKILL.md"))
                .filter_map(|(path, bytes)| {
                    let text = std::str::from_utf8(bytes).ok()?;
                    let (name, description) = skill_frontmatter(text)?;
                    let dir = path
                        .strip_suffix("/SKILL.md")
                        .and_then(|prefix| prefix.rsplit('/').next())
                        .unwrap_or("");
                    Some(json!({"name": name, "description": description, "dir": dir}))
                })
                .collect();
            let dest = self.root.join(&manifest.name);
            let installed = dest.join("plugin.json").is_file();
            let (enabled, installed_version) = if installed {
                match Self::read_manifest(&dest) {
                    Ok(current) => (current.enabled, Some(current.version)),
                    Err(_) => (false, None),
                }
            } else {
                (false, None)
            };
            packs.push(json!({
                "name": manifest.name,
                "version": manifest.version,
                "description": manifest.description,
                "skills": skills,
                "skill_count": skills.len(),
                "installed": installed,
                "enabled": enabled,
                "installed_version": installed_version,
                "source": "bundled",
            }));
        }
        json!({"root": self.root.to_string_lossy(), "packs": packs})
    }
    /// One-click install of a pack compiled into the binary. Files are written
    /// to a staging directory, validated (manifest, skills, dependencies), then
    /// atomically renamed into place; a failure leaves nothing behind.
    pub async fn install_bundled(&self, name: &str) -> Result<Value, WaseemError> {
        let pack = Self::bundled(name).ok_or_else(|| {
            WaseemError::Config(format!(
                "'{name}' is not a bundled plugin pack; use plugins.install or plugins.install_git for custom packs"
            ))
        })?;
        let root = self.root.clone();
        let pack_name = pack.name.to_owned();
        let files = pack.files;
        let dest = tokio::task::spawn_blocking(move || -> Result<PathBuf, WaseemError> {
            std::fs::create_dir_all(&root)?;
            let dest = root.join(&pack_name);
            if dest.try_exists()? {
                return Err(WaseemError::Config(format!(
                    "Plugin '{pack_name}' is already installed; enable or remove it instead"
                )));
            }
            let staging = root.join(format!(".{pack_name}.staging-{}", uuid::Uuid::new_v4()));
            let write = || -> Result<(), WaseemError> {
                for (relative, bytes) in files {
                    let safe = !relative.starts_with('/')
                        && !relative.contains('\\')
                        && relative
                            .split('/')
                            .all(|part| !part.is_empty() && part != "." && part != "..");
                    if !safe {
                        return Err(WaseemError::Config(format!(
                            "Bundled pack '{pack_name}' contains an unsafe path '{relative}'"
                        )));
                    }
                    let path = staging.join(relative);
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&path, bytes)?;
                }
                let manifest = Self::read_manifest(&staging)?;
                if manifest.name != pack_name {
                    return Err(WaseemError::Config(format!(
                        "Bundled pack '{pack_name}' declares '{}' in plugin.json",
                        manifest.name
                    )));
                }
                let skills = waseemos_agent::skills::load_skills_from_dir(&staging)?;
                if skills.is_empty() {
                    return Err(WaseemError::Config(format!(
                        "Bundled pack '{pack_name}' contains no SKILL.md files"
                    )));
                }
                waseemos_agent::skills::validate_dependencies(&skills)?;
                Ok(())
            };
            if let Err(error) = write() {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(error);
            }
            if let Err(error) = std::fs::rename(&staging, &dest) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(error.into());
            }
            Ok(dest)
        })
        .await
        .map_err(|error| WaseemError::Agent(error.to_string()))??;
        Ok(Self::row(&dest))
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
                    "source_url": manifest.source_url,
                    "source_ref": manifest.source_ref,
                    "source_commit": manifest.source_commit,
                    "skills": skills
                        .iter()
                        .map(|skill| json!({"name": skill.name, "description": skill.description, "priority": skill.priority, "tags": skill.tags, "depends_on": skill.depends_on}))
                        .collect::<Vec<_>>(),
                    "path": path,
                }),
                Err(error) => json!({
                    "name": manifest.name,
                    "version": manifest.version,
                    "description": manifest.description,
                    "enabled": manifest.enabled,
                    "source_url": manifest.source_url,
                    "source_ref": manifest.source_ref,
                    "source_commit": manifest.source_commit,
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

    /// Install a public HTTPS Git repository containing one plugin pack at its
    /// root. The repository is data only: no scripts or hooks are executed.
    pub async fn install_git(
        &self,
        url: &str,
        reference: Option<&str>,
    ) -> Result<Value, WaseemError> {
        validate_git_source(url, reference)?;
        let temp = tempfile::tempdir()?;
        let checkout = temp.path().join("checkout");
        clone_git_source(url, reference, &checkout).await?;
        let commit = git_revision(&checkout).await?;
        let manifest_path = checkout.join("plugin.json");
        let mut manifest = Self::read_manifest(&checkout)?;
        manifest.source_url = Some(url.to_owned());
        manifest.source_ref = reference.map(str::to_owned);
        manifest.source_commit = Some(commit);
        tokio::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?).await?;
        // Re-parse every skill and enforce dependencies before copying.
        let skills = waseemos_agent::skills::load_skills_from_dir(&checkout)?;
        if skills.is_empty() {
            return Err(WaseemError::Config(format!(
                "Git repository {url} has no SKILL.md files at its root"
            )));
        }
        self.install(&checkout.to_string_lossy()).await
    }

    /// Update a Git-installed plugin. Stage and validate the new tree before
    /// atomically swapping directories; restore the prior tree if the swap fails.
    pub async fn update_git(&self, name: &str) -> Result<Value, WaseemError> {
        let destination = self.dir(name)?;
        let current = Self::read_manifest(&destination)?;
        let url = current.source_url.as_deref().ok_or_else(|| {
            WaseemError::Config(format!("Plugin '{name}' was not installed from Git"))
        })?;
        let reference = current.source_ref.as_deref();
        validate_git_source(url, reference)?;
        let temp = tempfile::tempdir()?;
        let checkout = temp.path().join("checkout");
        clone_git_source(url, reference, &checkout).await?;
        let commit = git_revision(&checkout).await?;
        let mut manifest = Self::read_manifest(&checkout)?;
        if manifest.name != name {
            return Err(WaseemError::Config(format!(
                "Git source now declares plugin '{}', expected '{name}'",
                manifest.name
            )));
        }
        manifest.enabled = current.enabled;
        manifest.source_url = Some(url.to_owned());
        manifest.source_ref = reference.map(str::to_owned);
        manifest.source_commit = Some(commit);
        tokio::fs::write(
            checkout.join("plugin.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )
        .await?;
        let skills = waseemos_agent::skills::load_skills_from_dir(&checkout)?;
        if skills.is_empty() {
            return Err(WaseemError::Config(format!(
                "Git repository {url} has no SKILL.md files at its root"
            )));
        }
        let staging = self
            .root
            .join(format!(".{name}.staging-{}", uuid::Uuid::new_v4()));
        let backup = self
            .root
            .join(format!(".{name}.backup-{}", uuid::Uuid::new_v4()));
        let source = checkout.clone();
        let stage_copy = staging.clone();
        let copy_result = tokio::task::spawn_blocking(move || copy_tree(&source, &stage_copy))
            .await
            .map_err(|error| WaseemError::Agent(error.to_string()))?;
        if let Err(error) = copy_result {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(error);
        }
        if let Err(error) = tokio::fs::rename(&destination, &backup).await {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(error.into());
        }
        if let Err(error) = tokio::fs::rename(&staging, &destination).await {
            let _ = tokio::fs::rename(&backup, &destination).await;
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(error.into());
        }
        if let Err(error) = tokio::fs::remove_dir_all(&backup).await {
            tracing::warn!(plugin = %name, %error, "Updated plugin but could not remove its old backup directory");
        }
        Ok(Self::row(&destination))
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
            if entry.file_name() == ".git" {
                continue;
            }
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

fn validate_git_source(url: &str, reference: Option<&str>) -> Result<(), WaseemError> {
    let Some(authority_and_path) = url.strip_prefix("https://") else {
        return Err(WaseemError::Config(
            "Git skill source must be a public HTTPS URL".into(),
        ));
    };
    let authority = authority_and_path.split('/').next().unwrap_or_default();
    let host = authority
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if url.len() > 2048
        || authority.is_empty()
        || authority.contains('@')
        || authority.to_ascii_lowercase() != host
        || !matches!(
            host.as_str(),
            "github.com" | "gitlab.com" | "bitbucket.org" | "codeberg.org"
        )
        || url.contains('?')
        || url.contains('#')
        || url.chars().any(char::is_control)
        || url.chars().any(char::is_whitespace)
    {
        return Err(WaseemError::Config(
            "Git source URL must use github.com, gitlab.com, bitbucket.org, or codeberg.org over HTTPS; embedded credentials, query strings, fragments, whitespace, control characters, and URLs over 2048 bytes are rejected".into(),
        ));
    }
    if let Some(reference) = reference {
        if reference.is_empty()
            || reference.len() > 128
            || reference.starts_with('-')
            || reference.contains("..")
            || !reference
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "-._/".contains(character))
        {
            return Err(WaseemError::Config(
                "Git ref must be 1-128 ASCII letters, digits, '-', '.', '_' or '/' and may not contain '..'".into(),
            ));
        }
    }
    Ok(())
}

async fn clone_git_source(
    url: &str,
    reference: Option<&str>,
    destination: &Path,
) -> Result<(), WaseemError> {
    let mut command = tokio::process::Command::new("git");
    command
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--no-tags")
        .arg("--single-branch");
    if let Some(reference) = reference {
        command.arg("--branch").arg(reference);
    }
    command
        .arg("--")
        .arg(url)
        .arg(destination)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(180), command.output())
        .await
        .map_err(|_| WaseemError::Agent("Git skill clone exceeded the 180 second deadline".into()))?
        .map_err(|error| {
            WaseemError::Config(format!(
                "Could not start Git for skill installation: {error}. Install Git and ensure it is on PATH."
            ))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(WaseemError::Config(format!(
            "Git skill clone failed ({}): {}",
            output.status,
            stderr.trim().chars().take(1200).collect::<String>()
        )));
    }
    Ok(())
}

async fn git_revision(checkout: &Path) -> Result<String, WaseemError> {
    let output = tokio::process::Command::new("git")
        .arg("-C")
        .arg(checkout)
        .arg("rev-parse")
        .arg("HEAD")
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| WaseemError::Config(format!("Could not inspect Git revision: {error}")))?;
    if !output.status.success() {
        return Err(WaseemError::Config(format!(
            "Could not inspect cloned skill revision: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_professional_skill_pack_manifest_and_skills_validate() {
        let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("gateway crate should be inside the workspace")
            .to_path_buf();
        let pack = repository.join("plugins/waseemos-professional-skills");
        let manifest = PluginManager::read_manifest(&pack).unwrap();
        assert_eq!(manifest.name, "waseemos-professional-skills");

        let skills = waseemos_agent::skills::load_skills_from_dir(&pack).unwrap();
        assert!(!skills.is_empty(), "repository skill pack is empty");
        waseemos_agent::skills::validate_dependencies(&skills).unwrap();
    }

    #[test]
    fn git_sources_require_public_https_and_safe_refs() {
        assert!(validate_git_source("https://github.com/owner/repo.git", Some("main")).is_ok());
        assert!(
            validate_git_source("https://github.com/owner/repo.git", Some("release/v1.2")).is_ok()
        );
        assert!(validate_git_source("https://github.com/owner/repo.git", None).is_ok());
        assert!(validate_git_source("file:///C:/private/repo", None).is_err());
        assert!(validate_git_source("https://user:token@github.com/owner/repo", None).is_err());
        assert!(
            validate_git_source("https://github.com/owner/repo", Some("--upload-pack=evil"))
                .is_err()
        );
        assert!(validate_git_source("https://github.com/owner/repo", Some("../private")).is_err());
    }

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
    async fn bundled_pack_catalog_lists_real_skills_and_installs_in_one_click() {
        let dir = tempfile::tempdir().unwrap();
        let manager = PluginManager::new(dir.path().join("plugins"));
        let catalog = manager.catalog().await;
        let pack = catalog["packs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "waseemos-professional-skills")
            .expect("bundled professional pack must be listed");
        assert_eq!(pack["installed"], false);
        let skills = pack["skills"].as_array().unwrap();
        assert_eq!(skills.len(), pack["skill_count"].as_u64().unwrap() as usize);
        assert!(
            skills.len() >= 21,
            "expected the full pack, got {}",
            skills.len()
        );
        assert!(skills.iter().any(|skill| skill["name"] == "x-workflow"
            && !skill["description"].as_str().unwrap_or("").is_empty()));

        let row = manager
            .install_bundled("waseemos-professional-skills")
            .await
            .unwrap();
        assert_eq!(row["name"], "waseemos-professional-skills");
        assert_eq!(row["enabled"], true);
        assert!(row["error"].is_null(), "{row}");
        assert_eq!(row["skills"].as_array().unwrap().len(), skills.len());
        let installed_dir = dir.path().join("plugins/waseemos-professional-skills");
        assert!(installed_dir.join("plugin.json").is_file());
        assert!(installed_dir.join("skills/x-workflow/SKILL.md").is_file());

        // The catalog now reports the installed/enabled state truthfully.
        let catalog = manager.catalog().await;
        let pack = catalog["packs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "waseemos-professional-skills")
            .unwrap();
        assert_eq!(pack["installed"], true);
        assert_eq!(pack["enabled"], true);

        // Installed skills feed the agent's enabled skill set.
        let enabled = manager.enabled_skills().await.unwrap();
        assert_eq!(enabled.len(), skills.len());

        // A second install is refused without touching the installed tree.
        let error = manager
            .install_bundled("waseemos-professional-skills")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already installed"), "{error}");
        let error = manager.install_bundled("not-a-pack").await.unwrap_err();
        assert!(
            error.to_string().contains("not a bundled plugin pack"),
            "{error}"
        );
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
