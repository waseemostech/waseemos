//! Configuration file paths and directory resolution.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Get the WaseemOS home directory (`~/.waseemos`).
///
/// Resolution order:
/// 1. `WASEEMOS_HOME` when set (non-empty),
/// 2. legacy `WASEEMBOT_HOME` when set (non-empty),
/// 3. `~/.waseemos` if that directory already exists,
/// 4. legacy `~/.waseembot` if it exists (so existing installs keep their data),
/// 5. a fresh `~/.waseemos`.
pub fn waseemos_home() -> PathBuf {
    let home_dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    resolve_home(
        std::env::var_os("WASEEMOS_HOME"),
        std::env::var_os("WASEEMBOT_HOME"),
        &home_dir,
    )
}

fn resolve_home(
    new_env: Option<OsString>,
    legacy_env: Option<OsString>,
    home_dir: &Path,
) -> PathBuf {
    if let Some(custom) = new_env.filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    if let Some(custom) = legacy_env.filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    let preferred = home_dir.join(".waseemos");
    if preferred.exists() {
        return preferred;
    }
    let legacy = home_dir.join(".waseembot");
    if legacy.exists() {
        return legacy;
    }
    preferred
}

/// Path to the main config file (`waseemos.json`), falling back to an existing
/// legacy `waseembot.json` inside the resolved home directory when the new file
/// has not been created yet.
pub fn config_path() -> PathBuf {
    resolve_config_path(&waseemos_home())
}

fn resolve_config_path(home: &Path) -> PathBuf {
    let preferred = home.join("waseemos.json");
    if preferred.exists() {
        return preferred;
    }
    let legacy = home.join("waseembot.json");
    if legacy.exists() {
        return legacy;
    }
    preferred
}

/// Path to the credentials directory.
pub fn credentials_dir() -> PathBuf {
    waseemos_home().join("credentials")
}

/// Path to the sessions directory.
pub fn sessions_dir() -> PathBuf {
    waseemos_home().join("sessions")
}

/// Path to the auth profiles file.
pub fn auth_profiles_path() -> PathBuf {
    waseemos_home().join("auth-profiles.json")
}

/// Path to the models config.
pub fn models_config_path() -> PathBuf {
    waseemos_home().join("models.json")
}

/// Path to the gateway lock file.
pub fn gateway_lock_path() -> PathBuf {
    waseemos_home().join("gateway.lock")
}

/// Path to the default workspace directory.
pub fn default_workspace() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("waseem")
}

/// Ensure a directory exists, creating it if necessary.
pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        std::fs::create_dir_all(path)?;
    }
    Ok(())
}

/// Ensure the WaseemOS home directory structure exists.
pub fn ensure_home_dirs() -> std::io::Result<()> {
    ensure_dir(&waseemos_home())?;
    ensure_dir(&credentials_dir())?;
    ensure_dir(&sessions_dir())?;
    Ok(())
}

pub mod dirs {
    use std::path::PathBuf;

    pub fn home_dir() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            std::env::var("USERPROFILE")
                .ok()
                .map(PathBuf::from)
                .or_else(|| std::env::var("HOMEPATH").ok().map(PathBuf::from))
        }
        #[cfg(not(target_os = "windows"))]
        {
            std::env::var("HOME").ok().map(PathBuf::from)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "waseemos-paths-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_home_prefers_new_env_then_legacy_env_then_existing_dirs() {
        let root = scratch_dir("home");
        let custom_new = root.join("custom-new");
        let custom_legacy = root.join("custom-legacy");
        assert_eq!(
            resolve_home(
                Some(custom_new.clone().into()),
                Some(custom_legacy.clone().into()),
                &root
            ),
            custom_new
        );
        assert_eq!(
            resolve_home(None, Some(custom_legacy.clone().into()), &root),
            custom_legacy
        );
        let fresh_root = root.join("fresh");
        std::fs::create_dir_all(&fresh_root).unwrap();
        assert_eq!(
            resolve_home(None, None, &fresh_root),
            fresh_root.join(".waseemos")
        );
        let legacy_root = root.join("with-legacy");
        std::fs::create_dir_all(legacy_root.join(".waseemos")).unwrap();
        assert_eq!(
            resolve_home(None, None, &legacy_root),
            legacy_root.join(".waseemos")
        );
        std::fs::create_dir_all(legacy_root.join(".waseemos")).unwrap();
        assert_eq!(
            resolve_home(None, None, &legacy_root),
            legacy_root.join(".waseemos")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_path_falls_back_to_existing_legacy_json_only_when_new_missing() {
        let home = scratch_dir("config");
        let preferred = home.join("waseemos.json");
        let legacy = home.join("waseemos.json");
        assert_eq!(resolve_config_path(&home), preferred);

        std::fs::write(&legacy, "{}").unwrap();
        assert_eq!(resolve_config_path(&home), legacy);

        std::fs::write(&preferred, "{}").unwrap();
        assert_eq!(resolve_config_path(&home), preferred);
        assert_eq!(preferred.extension().and_then(|e| e.to_str()), Some("json"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
