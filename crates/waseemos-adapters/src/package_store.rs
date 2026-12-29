//! Immutable, digest-addressed storage for packages whose signed approval has
//! been verified by the durable trust store. Stored packages are data only.
use crate::{
    load_package_directory, package_digest, store::TrustStore, validate_adapter_id,
    PackageArtifact, SignedApproval, TrustError,
};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct InstalledPackage {
    pub adapter_id: String,
    pub version: String,
    pub package_sha256: String,
    pub path: PathBuf,
    /// False when on-disk bytes no longer match the digest-addressed directory.
    pub integrity_ok: bool,
}

#[derive(Debug, Clone)]
pub struct PackageStore {
    root: PathBuf,
}

impl PackageStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, TrustError> {
        let root = root.into();
        std::fs::create_dir_all(&root).map_err(store_error)?;
        let metadata = std::fs::symlink_metadata(&root).map_err(store_error)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(TrustError::InvalidPackage(
                "package-store root must be a real directory".into(),
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn install(
        &self,
        package: &PackageArtifact,
        approval: &SignedApproval,
        trust: &TrustStore,
        now: u64,
    ) -> Result<InstalledPackage, TrustError> {
        let digest = hex::encode(package_digest(package)?);
        let adapter_root = self.root.join(&package.manifest.id);
        let version_root = adapter_root.join(&package.manifest.version);
        std::fs::create_dir_all(&version_root).map_err(store_error)?;
        for path in [&adapter_root, &version_root] {
            let metadata = std::fs::symlink_metadata(path).map_err(store_error)?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(TrustError::InvalidPackage(
                    "package-store path contains a symlink or non-directory".into(),
                ));
            }
        }
        let destination = version_root.join(&digest);
        if destination.exists() {
            let existing = load_package_directory(&destination)?;
            if hex::encode(package_digest(&existing)?) != digest {
                return Err(TrustError::InvalidPackage(
                    "existing digest-addressed package failed integrity verification".into(),
                ));
            }
            trust.install_approval(package, approval, now)?;
            return Ok(InstalledPackage {
                adapter_id: package.manifest.id.clone(),
                version: package.manifest.version.clone(),
                package_sha256: digest,
                path: destination,
                integrity_ok: true,
            });
        }

        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&version_root)
            .map_err(store_error)?;
        let stage_path = staging.path().to_path_buf();
        let manifest = serde_json::to_vec(&package.manifest)
            .map_err(|error| TrustError::InvalidManifest(error.to_string()))?;
        std::fs::write(stage_path.join("adapter.json"), manifest).map_err(store_error)?;
        for (relative, bytes) in &package.files {
            let target = stage_path.join(relative);
            let parent = target.parent().ok_or_else(|| {
                TrustError::InvalidPackage("package file has no parent directory".into())
            })?;
            std::fs::create_dir_all(parent).map_err(store_error)?;
            std::fs::write(target, bytes).map_err(store_error)?;
        }
        let staged = load_package_directory(&stage_path)?;
        if package_digest(&staged)? != package_digest(package)? {
            return Err(TrustError::InvalidPackage(
                "staged package digest changed during copy".into(),
            ));
        }
        // Do not persist approval/grants unless exact bytes have reached a
        // verified staging tree. The installed directory remains non-executable.
        trust.install_approval(&staged, approval, now)?;
        let staging_path = staging.keep();
        if let Err(error) = std::fs::rename(&staging_path, &destination) {
            let _ = std::fs::remove_dir_all(&staging_path);
            if let Ok(existing) = load_package_directory(&destination) {
                if hex::encode(package_digest(&existing)?) == digest {
                    return Ok(InstalledPackage {
                        adapter_id: package.manifest.id.clone(),
                        version: package.manifest.version.clone(),
                        package_sha256: digest,
                        path: destination,
                        integrity_ok: true,
                    });
                }
            }
            return Err(store_error(error));
        }
        Ok(InstalledPackage {
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: digest,
            path: destination,
            integrity_ok: true,
        })
    }

    /// Locate and integrity-check one exact `(adapter_id, version)` package
    /// without scanning or hashing unrelated installed packages. Fails closed
    /// on invalid identities, symlinks, tampering, or ambiguous digest entries.
    pub fn find_exact(
        &self,
        adapter_id: &str,
        version: &str,
    ) -> Result<(InstalledPackage, PackageArtifact), TrustError> {
        validate_adapter_id(adapter_id)?;
        semver::Version::parse(version).map_err(|_| {
            TrustError::InvalidManifest("version must be valid semantic versioning".into())
        })?;
        let adapter_root = self.root.join(adapter_id);
        let version_root = adapter_root.join(version);
        for path in [&adapter_root, &version_root] {
            match std::fs::symlink_metadata(path) {
                Ok(metadata) => {
                    if !metadata.is_dir() || metadata.file_type().is_symlink() {
                        return Err(TrustError::InvalidPackage(
                            "package-store path contains a symlink or non-directory".into(),
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(TrustError::InvalidPackage(
                        "exact adapter version is not installed".into(),
                    ));
                }
                Err(error) => return Err(store_error(error)),
            }
        }
        let entries = sorted_dirs(&version_root)?;
        if entries.is_empty() {
            return Err(TrustError::InvalidPackage(
                "exact adapter version is not installed".into(),
            ));
        }
        if entries.len() > 1 {
            return Err(TrustError::InvalidPackage(
                "multiple package digests exist for this adapter version".into(),
            ));
        }
        let path = entries.into_iter().next().expect("checked single entry");
        let package_sha256 = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| TrustError::InvalidPackage("invalid package digest directory".into()))?
            .to_owned();
        let package = load_package_directory(&path)?;
        let actual_digest = hex::encode(package_digest(&package)?);
        if actual_digest != package_sha256
            || package.manifest.id != adapter_id
            || package.manifest.version != version
        {
            return Err(TrustError::InvalidPackage(
                "installed adapter integrity check failed".into(),
            ));
        }
        Ok((
            InstalledPackage {
                adapter_id: adapter_id.to_owned(),
                version: version.to_owned(),
                package_sha256,
                path,
                integrity_ok: true,
            },
            package,
        ))
    }

    pub fn list(&self) -> Result<Vec<InstalledPackage>, TrustError> {
        let mut result = Vec::new();
        let mut adapters = sorted_dirs(&self.root)?;
        for adapter in adapters.drain(..) {
            let Some(adapter_id) = adapter
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            let mut versions = sorted_dirs(&adapter)?;
            for version in versions.drain(..) {
                let mut packages = sorted_dirs(&version)?;
                for path in packages.drain(..) {
                    let Some(package_sha256) = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_owned)
                    else {
                        continue;
                    };
                    let loaded = load_package_directory(&path);
                    let (version_text, integrity_ok) = match loaded {
                        Ok(package) => {
                            let digest = hex::encode(package_digest(&package)?);
                            (
                                package.manifest.version,
                                digest == package_sha256 && package.manifest.id == adapter_id,
                            )
                        }
                        Err(_) => (
                            version
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("unknown")
                                .to_owned(),
                            false,
                        ),
                    };
                    result.push(InstalledPackage {
                        adapter_id: adapter_id.clone(),
                        version: version_text,
                        package_sha256,
                        path,
                        integrity_ok,
                    });
                }
            }
        }
        Ok(result)
    }
}

fn sorted_dirs(root: &Path) -> Result<Vec<PathBuf>, TrustError> {
    match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(TrustError::InvalidPackage(
                "package-store path contains a symlink or non-directory".into(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(store_error(error)),
    }
    let mut entries = std::fs::read_dir(root)
        .map_err(store_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(store_error)?;
    entries.sort_by_key(|entry| entry.file_name());
    let mut directories = Vec::new();
    for entry in entries {
        let metadata = entry.file_type().map_err(store_error)?;
        if metadata.is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            directories.push(entry.path());
        }
    }
    Ok(directories)
}

fn store_error(error: impl std::fmt::Display) -> TrustError {
    TrustError::Store(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{package_digest, store::TrustStore, AdapterManifest, ApprovalBody};
    use ed25519_dalek::{Signer, SigningKey};
    use std::collections::BTreeMap;

    #[test]
    fn approved_package_installs_by_digest_lists_and_reports_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let trust = TrustStore::open(dir.path().join("trust.db")).unwrap();
        let store = PackageStore::open(dir.path().join("packages")).unwrap();
        let signing = SigningKey::from_bytes(&[31; 32]);
        trust
            .trust_key(
                &hex::encode(signing.verifying_key().to_bytes()),
                "fixture",
                1,
            )
            .unwrap();
        let package = PackageArtifact {
            manifest: AdapterManifest {
                schema_version: 1,
                id: "example.calendar".into(),
                version: "1.2.3".into(),
                api_version: 1,
                target: "wasm32-wasip1".into(),
                entrypoint: "module.wasm".into(),
                capabilities: vec!["calendar.read".into()],
                permissions: vec!["calendar.read".into()],
            },
            files: BTreeMap::from([("module.wasm".into(), b"fixture".to_vec())]),
        };
        let body = ApprovalBody {
            schema_version: 1,
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: hex::encode(package_digest(&package).unwrap()),
            permissions: package.manifest.permissions.clone(),
            policy_revision: 1,
            issued_at_unix: 2,
            expires_at_unix: 100,
        };
        let approval = SignedApproval {
            key_id: crate::trusted_key_id(&signing.verifying_key().to_bytes()),
            signature_hex: hex::encode(
                signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes(),
            ),
            body,
        };
        let installed = store.install(&package, &approval, &trust, 10).unwrap();
        assert!(installed.integrity_ok);
        assert!(installed.path.ends_with(&installed.package_sha256));
        assert_eq!(store.list().unwrap().len(), 1);
        std::fs::write(installed.path.join("module.wasm"), b"tampered").unwrap();
        assert!(!store.list().unwrap()[0].integrity_ok);
        assert!(store.find_exact("example.calendar", "1.2.3").is_err());
        assert!(store.install(&package, &approval, &trust, 10).is_err());
    }

    #[test]
    fn find_exact_validates_identity_rejects_traversal_and_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        let trust = TrustStore::open(dir.path().join("trust.db")).unwrap();
        let store = PackageStore::open(dir.path().join("packages")).unwrap();
        let signing = SigningKey::from_bytes(&[32; 32]);
        trust
            .trust_key(
                &hex::encode(signing.verifying_key().to_bytes()),
                "fixture",
                1,
            )
            .unwrap();
        let package = PackageArtifact {
            manifest: AdapterManifest {
                schema_version: 1,
                id: "example.exact".into(),
                version: "2.0.0".into(),
                api_version: 1,
                target: "wasm32-wasip1".into(),
                entrypoint: "module.wasm".into(),
                capabilities: vec!["exact.run".into()],
                permissions: vec!["exact.run".into()],
            },
            files: BTreeMap::from([("module.wasm".into(), b"fixture-v2".to_vec())]),
        };
        let body = ApprovalBody {
            schema_version: 1,
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: hex::encode(package_digest(&package).unwrap()),
            permissions: package.manifest.permissions.clone(),
            policy_revision: 1,
            issued_at_unix: 2,
            expires_at_unix: 100,
        };
        let approval = SignedApproval {
            key_id: crate::trusted_key_id(&signing.verifying_key().to_bytes()),
            signature_hex: hex::encode(
                signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes(),
            ),
            body,
        };
        assert!(store.find_exact("../escape", "2.0.0").is_err());
        assert!(store.find_exact("example.exact", "../1").is_err());
        assert!(store.find_exact("example.exact", "2.0.0").is_err());

        let installed = store.install(&package, &approval, &trust, 10).unwrap();
        let (found, loaded) = store.find_exact("example.exact", "2.0.0").unwrap();
        assert_eq!(found.package_sha256, installed.package_sha256);
        assert_eq!(
            package_digest(&loaded).unwrap(),
            package_digest(&package).unwrap()
        );

        let second_digest_dir = installed.path.parent().unwrap().join("deadbeef");
        std::fs::create_dir_all(&second_digest_dir).unwrap();
        let err = store.find_exact("example.exact", "2.0.0").unwrap_err();
        assert!(err.to_string().contains("multiple package digests"));
    }
}
