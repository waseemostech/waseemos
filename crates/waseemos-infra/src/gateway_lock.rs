//! Kernel-owned exclusive gateway lock, automatically released on exit/crash.
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};
use waseemos_types::WaseemError;

pub struct GatewayLock {
    file: File,
}

impl Drop for GatewayLock {
    fn drop(&mut self) {
        // A child may inherit a duplicate of this open file description during
        // process creation. Closing only the parent's descriptor can leave the
        // kernel lock held until that child exits. Explicitly release it first.
        if let Err(error) = self.file.unlock() {
            tracing::warn!(%error, "Gateway lock release failed");
        }
    }
}

/// Keep the returned guard alive for the entire gateway lifetime. The lock file
/// remains on disk: deleting it can allow another process to lock a different inode.
pub fn acquire_lock(path: &Path) -> Result<GatewayLock, WaseemError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    file.try_lock().map_err(|_| WaseemError::GatewayLocked)?;
    file.set_len(0)?;
    writeln!(file, "{}", std::process::id())?;
    file.sync_all()?;
    Ok(GatewayLock { file })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_until_guard_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/gateway.lock");
        let guard = acquire_lock(&path).unwrap();
        assert!(matches!(
            acquire_lock(&path),
            Err(WaseemError::GatewayLocked)
        ));
        drop(guard);
        assert!(acquire_lock(&path).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn release_does_not_wait_for_a_child_with_an_inherited_descriptor() {
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gateway.lock");
        let guard = acquire_lock(&path).unwrap();
        let mut child = Command::new("sh")
            .args(["-c", "exec sleep 5"])
            .stdin(Stdio::from(guard.file.try_clone().unwrap()))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        drop(guard);
        let reacquired = acquire_lock(&path);
        let alive = child.try_wait().unwrap().is_none();
        if alive {
            child.kill().unwrap();
        }
        child.wait().unwrap();
        assert!(alive, "Child must still hold its inherited descriptor");
        assert!(
            reacquired.is_ok(),
            "Parent shutdown must release the lock before child exit"
        );
    }
}
