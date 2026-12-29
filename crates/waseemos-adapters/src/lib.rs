//! Trust, immutable package storage, and restricted one-shot WASI execution
//! for adapter packages. The Gateway still owns no generic adapter lifecycle;
//! this crate's host is called only with exact package bytes and grants.
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub mod package_store;
pub mod store;
pub mod wasm_host;

pub const MAX_PACKAGE_FILES: usize = 4096;
pub const MAX_PACKAGE_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_APPROVAL_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterManifest {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub api_version: u32,
    pub target: String,
    pub entrypoint: String,
    pub capabilities: Vec<String>,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PackageArtifact {
    pub manifest: AdapterManifest,
    /// Relative forward-slash paths to exact file bytes. Paths are restricted
    /// to ASCII to make case folding and normalization deterministic.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Reads a package directory using `adapter.json` as the strict manifest.
/// Symlinks and special files are rejected and no path is allowed to escape
/// the selected package root.
pub fn load_package_directory(root: &std::path::Path) -> Result<PackageArtifact, TrustError> {
    let root_meta = std::fs::symlink_metadata(root)
        .map_err(|error| TrustError::InvalidPackage(error.to_string()))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err(TrustError::InvalidPackage(
            "package root must be a real directory".into(),
        ));
    }
    let manifest_path = root.join("adapter.json");
    let manifest_meta = std::fs::symlink_metadata(&manifest_path)
        .map_err(|_| TrustError::InvalidManifest("adapter.json is missing or unreadable".into()))?;
    if !manifest_meta.is_file() || manifest_meta.file_type().is_symlink() {
        return Err(TrustError::InvalidManifest(
            "adapter.json must be a regular file".into(),
        ));
    }
    let manifest_bytes = std::fs::read(&manifest_path)
        .map_err(|_| TrustError::InvalidManifest("adapter.json is missing or unreadable".into()))?;
    if manifest_bytes.len() > 64 * 1024 {
        return Err(TrustError::InvalidManifest(
            "adapter.json exceeds 64 KiB".into(),
        ));
    }
    let manifest: AdapterManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| TrustError::InvalidManifest(error.to_string()))?;
    validate_manifest(&manifest)?;
    let mut files = BTreeMap::new();
    let mut queue = vec![root.to_path_buf()];
    let mut total = 0usize;
    while let Some(directory) = queue.pop() {
        let mut entries = std::fs::read_dir(&directory)
            .map_err(|error| TrustError::InvalidPackage(error.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| TrustError::InvalidPackage(error.to_string()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|error| TrustError::InvalidPackage(error.to_string()))?;
            if kind.is_symlink() {
                return Err(TrustError::InvalidPackage(
                    "symlinks are not allowed in package directories".into(),
                ));
            }
            if kind.is_dir() {
                queue.push(path);
            } else if kind.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|error| TrustError::InvalidPackage(error.to_string()))?;
                let relative = relative.to_string_lossy().replace('\\', "/");
                if relative == "adapter.json" {
                    continue;
                }
                validate_package_path(&relative)?;
                let bytes = std::fs::read(&path)
                    .map_err(|error| TrustError::InvalidPackage(error.to_string()))?;
                total = total
                    .checked_add(bytes.len())
                    .ok_or_else(|| TrustError::InvalidPackage("package size overflow".into()))?;
                if total > MAX_PACKAGE_BYTES || files.len() >= MAX_PACKAGE_FILES {
                    return Err(TrustError::InvalidPackage(
                        "package exceeds file-count or size limits".into(),
                    ));
                }
                files.insert(relative, bytes);
            } else {
                return Err(TrustError::InvalidPackage(
                    "special files are not allowed in package directories".into(),
                ));
            }
        }
    }
    let package = PackageArtifact { manifest, files };
    package_digest(&package)?;
    Ok(package)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalBody {
    pub schema_version: u32,
    pub adapter_id: String,
    pub version: String,
    pub package_sha256: String,
    pub permissions: Vec<String>,
    pub policy_revision: u64,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedApproval {
    pub key_id: String,
    pub body: ApprovalBody,
    /// Lowercase hexadecimal Ed25519 signature over canonical `body` bytes.
    pub signature_hex: String,
}

#[derive(Debug, Clone)]
pub struct TrustedKey {
    pub id: String,
    pub verifying_key: VerifyingKey,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedApproval {
    pub package_sha256: String,
    pub policy_revision: u64,
    pub expires_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionGrant {
    pub adapter_id: String,
    pub version: String,
    pub package_sha256: String,
    pub permission: String,
    pub expires_at_unix: u64,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustError {
    InvalidManifest(String),
    InvalidPackage(String),
    InvalidApproval(String),
    UnknownKey,
    RevokedKey,
    InvalidSignature,
    PermissionDenied,
    Store(String),
    Runtime(String),
}

impl std::fmt::Display for TrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidManifest(message) => write!(f, "invalid adapter manifest: {message}"),
            Self::InvalidPackage(message) => write!(f, "invalid adapter package: {message}"),
            Self::InvalidApproval(message) => write!(f, "invalid adapter approval: {message}"),
            Self::UnknownKey => f.write_str("approval key is not trusted"),
            Self::RevokedKey => f.write_str("approval key has been revoked"),
            Self::InvalidSignature => f.write_str("approval signature is invalid"),
            Self::PermissionDenied => {
                f.write_str("permission is not granted for this package version")
            }
            Self::Store(message) => write!(f, "adapter trust store: {message}"),
            Self::Runtime(message) => write!(f, "adapter WASM runtime: {message}"),
        }
    }
}

impl std::error::Error for TrustError {}

pub fn validate_adapter_id(id: &str) -> Result<(), TrustError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        || !id.as_bytes()[0].is_ascii_lowercase()
        || id
            .chars()
            .last()
            .is_some_and(|c| matches!(c, '.' | '-' | '_'))
        || id.contains("..")
    {
        return Err(TrustError::InvalidManifest(
            "id must be a lowercase ASCII identifier".into(),
        ));
    }
    Ok(())
}

pub fn validate_manifest(manifest: &AdapterManifest) -> Result<(), TrustError> {
    if manifest.schema_version != 1 || manifest.api_version == 0 {
        return Err(TrustError::InvalidManifest(
            "unsupported schema or API version".into(),
        ));
    }
    validate_adapter_id(&manifest.id)?;
    semver::Version::parse(&manifest.version).map_err(|_| {
        TrustError::InvalidManifest("version must be valid semantic versioning".into())
    })?;
    if manifest.target.is_empty()
        || manifest.target.len() > 128
        || !manifest
            .target
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(TrustError::InvalidManifest(
            "target must be a bounded lowercase platform identifier".into(),
        ));
    }
    validate_package_path(&manifest.entrypoint)?;
    validate_sorted_tokens("capabilities", &manifest.capabilities)?;
    validate_sorted_tokens("permissions", &manifest.permissions)?;
    Ok(())
}

fn validate_sorted_tokens(field: &str, values: &[String]) -> Result<(), TrustError> {
    if values.len() > 256
        || values.iter().any(|v| {
            v.is_empty()
                || v.len() > 256
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._:-/".contains(&b))
                || v.contains("..")
                || v.contains('*')
        })
    {
        return Err(TrustError::InvalidManifest(format!(
            "{field} contains an invalid token"
        )));
    }
    if values.windows(2).any(|w| w[0] >= w[1]) {
        return Err(TrustError::InvalidManifest(format!(
            "{field} must be sorted and unique"
        )));
    }
    Ok(())
}

fn validate_package_path(path: &str) -> Result<(), TrustError> {
    if path.is_empty()
        || path.len() > 512
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
    {
        return Err(TrustError::InvalidPackage(
            "path must be a bounded relative forward-slash path".into(),
        ));
    }
    for part in path.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(TrustError::InvalidPackage(
                "path contains an unsafe or non-ASCII component".into(),
            ));
        }
    }
    Ok(())
}

/// Computes a domain-separated digest over the manifest and sorted exact file
/// bytes. It rejects case-fold collisions so the same package cannot resolve
/// to different files on case-sensitive and case-insensitive filesystems.
pub fn package_digest(package: &PackageArtifact) -> Result<[u8; 32], TrustError> {
    validate_manifest(&package.manifest)?;
    if package.files.is_empty() || package.files.len() > MAX_PACKAGE_FILES {
        return Err(TrustError::InvalidPackage(
            "file count is outside supported limits".into(),
        ));
    }
    let mut total = 0usize;
    let mut folded = BTreeSet::new();
    for (path, contents) in &package.files {
        validate_package_path(path)?;
        total = total
            .checked_add(contents.len())
            .ok_or_else(|| TrustError::InvalidPackage("package size overflow".into()))?;
        if total > MAX_PACKAGE_BYTES || !folded.insert(path.to_ascii_lowercase()) {
            return Err(TrustError::InvalidPackage(
                "package exceeds size limit or has case-colliding paths".into(),
            ));
        }
    }
    if !package.files.contains_key(&package.manifest.entrypoint) {
        return Err(TrustError::InvalidPackage(
            "manifest entrypoint is missing".into(),
        ));
    }
    let manifest = serde_json::to_vec(&package.manifest)
        .map_err(|e| TrustError::InvalidManifest(e.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(b"waseemos-adapter-package-v1\0");
    hasher.update((manifest.len() as u64).to_be_bytes());
    hasher.update(manifest);
    for (path, contents) in &package.files {
        hasher.update((path.len() as u64).to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update((contents.len() as u64).to_be_bytes());
        hasher.update(contents);
    }
    Ok(hasher.finalize().into())
}

pub fn trusted_key_id(public_key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"waseemos-trust-key-v1\0");
    hasher.update(public_key);
    hex::encode(hasher.finalize())
}

/// Verifies a signed approval against the exact package, trusted key and time.
pub fn verify_approval(
    package: &PackageArtifact,
    approval: &SignedApproval,
    key: &TrustedKey,
    now: u64,
) -> Result<VerifiedApproval, TrustError> {
    let digest = package_digest(package).map_err(|e| TrustError::InvalidApproval(e.to_string()))?;
    let body = &approval.body;
    if approval.key_id != key.id || key.id != trusted_key_id(&key.verifying_key.to_bytes()) {
        return Err(TrustError::UnknownKey);
    }
    if key.revoked {
        return Err(TrustError::RevokedKey);
    }
    if body.schema_version != 1
        || body.adapter_id != package.manifest.id
        || body.version != package.manifest.version
        || body.package_sha256 != hex::encode(digest)
        || body.permissions != package.manifest.permissions
    {
        return Err(TrustError::InvalidApproval(
            "approval does not bind the exact package identity and permissions".into(),
        ));
    }
    if body.issued_at_unix > now
        || body.expires_at_unix <= now
        || body.expires_at_unix.saturating_sub(body.issued_at_unix) > MAX_APPROVAL_TTL_SECONDS
        || body.issued_at_unix > i64::MAX as u64
        || body.expires_at_unix > i64::MAX as u64
        || body.policy_revision > i64::MAX as u64
    {
        return Err(TrustError::InvalidApproval(
            "approval is expired, not yet valid, or exceeds maximum lifetime".into(),
        ));
    }
    let signature_bytes =
        hex::decode(&approval.signature_hex).map_err(|_| TrustError::InvalidSignature)?;
    let signature =
        Signature::from_slice(&signature_bytes).map_err(|_| TrustError::InvalidSignature)?;
    let message =
        serde_json::to_vec(body).map_err(|e| TrustError::InvalidApproval(e.to_string()))?;
    key.verifying_key
        .verify_strict(&message, &signature)
        .map_err(|_| TrustError::InvalidSignature)?;
    Ok(VerifiedApproval {
        package_sha256: body.package_sha256.clone(),
        policy_revision: body.policy_revision,
        expires_at_unix: body.expires_at_unix,
    })
}

pub fn authorize(
    grant: &PermissionGrant,
    package: &PackageArtifact,
    permission: &str,
    now: u64,
) -> Result<(), TrustError> {
    let digest = hex::encode(package_digest(package)?);
    if grant.revoked
        || grant.expires_at_unix <= now
        || grant.adapter_id != package.manifest.id
        || grant.version != package.manifest.version
        || grant.package_sha256 != digest
        || grant.permission != permission
        || !package.manifest.permissions.iter().any(|p| p == permission)
    {
        return Err(TrustError::PermissionDenied);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn package() -> PackageArtifact {
        PackageArtifact {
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
            files: BTreeMap::from([("module.wasm".into(), b"fixture-module".to_vec())]),
        }
    }

    #[test]
    fn digest_is_stable_and_changes_with_any_signed_input() {
        let first = package();
        let mut second = first.clone();
        second.files.insert("extra.txt".into(), b"x".to_vec());
        assert_eq!(
            package_digest(&first).unwrap(),
            package_digest(&first).unwrap()
        );
        assert_ne!(
            package_digest(&first).unwrap(),
            package_digest(&second).unwrap()
        );
    }

    #[test]
    fn signed_approval_binds_package_key_and_time() {
        let package = package();
        let signing = SigningKey::from_bytes(&[7; 32]);
        let key = TrustedKey {
            id: trusted_key_id(&signing.verifying_key().to_bytes()),
            verifying_key: signing.verifying_key(),
            revoked: false,
        };
        let body = ApprovalBody {
            schema_version: 1,
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: hex::encode(package_digest(&package).unwrap()),
            permissions: package.manifest.permissions.clone(),
            policy_revision: 2,
            issued_at_unix: 10,
            expires_at_unix: 100,
        };
        let signature_hex =
            hex::encode(signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes());
        let approval = SignedApproval {
            key_id: key.id.clone(),
            body,
            signature_hex,
        };
        assert!(verify_approval(&package, &approval, &key, 50).is_ok());
        assert_eq!(
            verify_approval(&package, &approval, &key, 100),
            Err(TrustError::InvalidApproval(
                "approval is expired, not yet valid, or exceeds maximum lifetime".into()
            ))
        );
        let mut revoked = key.clone();
        revoked.revoked = true;
        assert_eq!(
            verify_approval(&package, &approval, &revoked, 50),
            Err(TrustError::RevokedKey)
        );
        let mut changed_bytes = package.clone();
        changed_bytes
            .files
            .insert("module.wasm".into(), b"tampered-module".to_vec());
        assert!(verify_approval(&changed_bytes, &approval, &key, 50).is_err());
        let mut tampered = approval.clone();
        let replacement = if tampered.signature_hex.starts_with('0') {
            "1"
        } else {
            "0"
        };
        tampered.signature_hex.replace_range(0..1, replacement);
        assert_eq!(
            verify_approval(&package, &tampered, &key, 50),
            Err(TrustError::InvalidSignature)
        );
        let other_signing = SigningKey::from_bytes(&[8; 32]);
        let untrusted = TrustedKey {
            id: trusted_key_id(&other_signing.verifying_key().to_bytes()),
            verifying_key: other_signing.verifying_key(),
            revoked: false,
        };
        assert_eq!(
            verify_approval(&package, &approval, &untrusted, 50),
            Err(TrustError::UnknownKey)
        );
    }

    #[test]
    fn permissions_are_bound_to_exact_package_version_and_expiry() {
        let package = package();
        let grant = PermissionGrant {
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: hex::encode(package_digest(&package).unwrap()),
            permission: "calendar.read".into(),
            expires_at_unix: 50,
            revoked: false,
        };
        assert_eq!(authorize(&grant, &package, "calendar.read", 49), Ok(()));
        assert_eq!(
            authorize(&grant, &package, "calendar.read", 50),
            Err(TrustError::PermissionDenied)
        );
        assert_eq!(
            authorize(&grant, &package, "calendar.write", 49),
            Err(TrustError::PermissionDenied)
        );
        let mut wrong_version = grant.clone();
        wrong_version.version = "1.2.4".into();
        assert_eq!(
            authorize(&wrong_version, &package, "calendar.read", 49),
            Err(TrustError::PermissionDenied)
        );
    }

    #[test]
    fn paths_and_manifest_lists_are_strict() {
        let mut invalid_package = package();
        invalid_package.files.insert("../escape".into(), vec![]);
        assert!(package_digest(&invalid_package).is_err());
        let mut colliding_paths = package();
        colliding_paths
            .files
            .insert("MODULE.WASM".into(), b"case collision".to_vec());
        assert!(package_digest(&colliding_paths).is_err());
        let mut manifest = package().manifest;
        manifest.permissions.push("calendar.read".into());
        assert!(validate_manifest(&manifest).is_err());
    }

    #[test]
    fn package_directory_loads_strict_manifest_and_exact_files() {
        let directory = tempfile::tempdir().unwrap();
        let package = package();
        std::fs::write(
            directory.path().join("adapter.json"),
            serde_json::to_vec(&package.manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(directory.path().join("module.wasm"), b"fixture-module").unwrap();
        let loaded = load_package_directory(directory.path()).unwrap();
        assert_eq!(
            package_digest(&loaded).unwrap(),
            package_digest(&package).unwrap()
        );

        std::fs::write(directory.path().join("extra.txt"), b"extra").unwrap();
        assert_ne!(
            package_digest(&load_package_directory(directory.path()).unwrap()).unwrap(),
            package_digest(&package).unwrap()
        );
    }
}
