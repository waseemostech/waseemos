//! Durable trust roots and exact-version grants. Private signing keys are
//! deliberately never stored here; operators provision public keys explicitly.
use crate::{
    authorize, package_digest, trusted_key_id, verify_approval, PackageArtifact, PermissionGrant,
    SignedApproval, TrustError, TrustedKey,
};
use ed25519_dalek::VerifyingKey;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: i64 = 2;
type AuthorizationRow = (String, Vec<u8>, Option<i64>, Option<i64>, i64, i64);

#[derive(Debug, Clone, Serialize)]
pub struct TrustedKeyRecord {
    pub key_id: String,
    pub public_key_hex: String,
    pub label: String,
    pub added_at_unix: u64,
    pub revoked_at_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GrantRecord {
    pub grant_id: String,
    pub adapter_id: String,
    pub version: String,
    pub package_sha256: String,
    pub permission: String,
    pub key_id: String,
    pub expires_at_unix: u64,
    pub revoked: bool,
    pub expired: bool,
}

#[derive(Debug, Clone)]
pub struct TrustStore {
    path: PathBuf,
}

impl TrustStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, TrustError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(store_error)?;
        }
        let store = Self { path };
        let conn = store.connect()?;
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(store_error)?;
        if version > SCHEMA_VERSION {
            return Err(TrustError::Store(format!(
                "database schema {version} is newer than supported schema {SCHEMA_VERSION}"
            )));
        }
        conn.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS trusted_keys (
               key_id TEXT PRIMARY KEY NOT NULL,
               public_key BLOB NOT NULL CHECK(length(public_key) = 32),
               label TEXT NOT NULL,
               added_at INTEGER NOT NULL,
               revoked_at INTEGER,
               revoke_reason TEXT
             );
             CREATE TABLE IF NOT EXISTS approvals (
               approval_id TEXT PRIMARY KEY NOT NULL,
               key_id TEXT NOT NULL REFERENCES trusted_keys(key_id),
               adapter_id TEXT NOT NULL,
               version TEXT NOT NULL,
               package_sha256 TEXT NOT NULL,
               policy_revision INTEGER NOT NULL,
               issued_at INTEGER NOT NULL,
               expires_at INTEGER NOT NULL,
               signed_approval_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS permission_grants (
               grant_id TEXT PRIMARY KEY NOT NULL,
               approval_id TEXT NOT NULL REFERENCES approvals(approval_id),
               permission TEXT NOT NULL,
               revoked_at INTEGER,
               UNIQUE(approval_id, permission)
             );
             CREATE INDEX IF NOT EXISTS permission_grants_lookup
               ON permission_grants(permission, approval_id);
             CREATE TABLE IF NOT EXISTS adapter_policy (
               singleton INTEGER PRIMARY KEY NOT NULL CHECK(singleton = 1),
               revision INTEGER NOT NULL CHECK(revision > 0),
               updated_at INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO adapter_policy(singleton, revision, updated_at) VALUES (1, 1, 0);
             PRAGMA user_version = 2;
             COMMIT;",
        )
        .map_err(store_error)?;
        let check: String = conn
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .map_err(store_error)?;
        if check != "ok" {
            return Err(TrustError::Store(format!(
                "SQLite quick_check failed: {check}"
            )));
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn policy_revision(&self) -> Result<u64, TrustError> {
        let conn = self.connect()?;
        let revision: i64 = conn
            .query_row(
                "SELECT revision FROM adapter_policy WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .map_err(store_error)?;
        u64::try_from(revision).map_err(store_error)
    }

    /// Advance the default-deny authorization revision. Existing approvals
    /// remain auditable but stop authorizing calls immediately.
    pub fn advance_policy(&self, revision: u64, now: u64) -> Result<u64, TrustError> {
        if revision == 0 || revision > i64::MAX as u64 || now > i64::MAX as u64 {
            return Err(TrustError::Store(
                "policy revision and time must be positive SQLite integers".into(),
            ));
        }
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(store_error)?;
        let current: i64 = tx
            .query_row(
                "SELECT revision FROM adapter_policy WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .map_err(store_error)?;
        let current = u64::try_from(current).map_err(store_error)?;
        if revision <= current {
            return Err(TrustError::Store(format!(
                "policy revision must be greater than current revision {current}"
            )));
        }
        let updated = tx
            .execute(
                "UPDATE adapter_policy SET revision = ?1, updated_at = ?2 WHERE singleton = 1 AND revision = ?3",
                params![revision as i64, now as i64, current as i64],
            )
            .map_err(store_error)?;
        if updated != 1 {
            return Err(TrustError::Store(
                "policy revision changed concurrently; retry with current revision".into(),
            ));
        }
        tx.commit().map_err(store_error)?;
        Ok(revision)
    }

    fn connect(&self) -> Result<Connection, TrustError> {
        let conn = Connection::open(&self.path).map_err(store_error)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(store_error)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;",
        )
        .map_err(store_error)?;
        Ok(conn)
    }

    pub fn trust_key(
        &self,
        public_key_hex: &str,
        label: &str,
        now: u64,
    ) -> Result<TrustedKeyRecord, TrustError> {
        if now > i64::MAX as u64 {
            return Err(TrustError::Store(
                "time exceeds SQLite integer range".into(),
            ));
        }
        if label.trim().is_empty() || label.len() > 64 || label.chars().any(char::is_control) {
            return Err(TrustError::Store(
                "label must be 1-64 printable characters".into(),
            ));
        }
        let bytes = hex::decode(public_key_hex)
            .map_err(|_| TrustError::Store("public key must be 64 hex characters".into()))?;
        let public_key: [u8; 32] = bytes
            .try_into()
            .map_err(|_| TrustError::Store("public key must be 32 bytes".into()))?;
        VerifyingKey::from_bytes(&public_key)
            .map_err(|_| TrustError::Store("public key is not a valid Ed25519 key".into()))?;
        let key_id = trusted_key_id(&public_key);
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO trusted_keys(key_id, public_key, label, added_at) VALUES (?1, ?2, ?3, ?4)",
            params![key_id, public_key.as_slice(), label.trim(), now as i64],
        )
        .map_err(store_error)?;
        Ok(TrustedKeyRecord {
            key_id,
            public_key_hex: hex::encode(public_key),
            label: label.trim().to_owned(),
            added_at_unix: now,
            revoked_at_unix: None,
        })
    }

    pub fn list_keys(&self) -> Result<Vec<TrustedKeyRecord>, TrustError> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT key_id, public_key, label, added_at, revoked_at FROM trusted_keys ORDER BY added_at, key_id")
            .map_err(store_error)?;
        let rows = stmt
            .query_map([], |row| {
                let public_key: Vec<u8> = row.get(1)?;
                Ok(TrustedKeyRecord {
                    key_id: row.get(0)?,
                    public_key_hex: hex::encode(public_key),
                    label: row.get(2)?,
                    added_at_unix: row.get::<_, i64>(3)?.max(0) as u64,
                    revoked_at_unix: row
                        .get::<_, Option<i64>>(4)?
                        .map(|value| value.max(0) as u64),
                })
            })
            .map_err(store_error)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(store_error)
    }

    pub fn revoke_key(&self, key_id: &str, reason: &str, now: u64) -> Result<bool, TrustError> {
        if now > i64::MAX as u64 {
            return Err(TrustError::Store(
                "time exceeds SQLite integer range".into(),
            ));
        }
        if reason.trim().is_empty() || reason.len() > 256 || reason.chars().any(char::is_control) {
            return Err(TrustError::Store(
                "revocation reason must be 1-256 printable characters".into(),
            ));
        }
        let conn = self.connect()?;
        let changed = conn
            .execute(
                "UPDATE trusted_keys SET revoked_at = COALESCE(revoked_at, ?2), revoke_reason = COALESCE(revoke_reason, ?3) WHERE key_id = ?1",
                params![key_id, now as i64, reason.trim()],
            )
            .map_err(store_error)?;
        if changed == 0 {
            return Err(TrustError::UnknownKey);
        }
        Ok(true)
    }

    pub fn install_approval(
        &self,
        package: &PackageArtifact,
        approval: &SignedApproval,
        now: u64,
    ) -> Result<usize, TrustError> {
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(store_error)?;
        let current_policy: i64 = tx
            .query_row(
                "SELECT revision FROM adapter_policy WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .map_err(store_error)?;
        let key_row: Option<(Vec<u8>, Option<i64>)> = tx
            .query_row(
                "SELECT public_key, revoked_at FROM trusted_keys WHERE key_id = ?1",
                [&approval.key_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(store_error)?;
        let (public_bytes, revoked_at) = key_row.ok_or(TrustError::UnknownKey)?;
        if revoked_at.is_some() {
            return Err(TrustError::RevokedKey);
        }
        let public_key: [u8; 32] = public_bytes
            .try_into()
            .map_err(|_| TrustError::Store("stored key has invalid length".into()))?;
        let key = TrustedKey {
            id: approval.key_id.clone(),
            verifying_key: VerifyingKey::from_bytes(&public_key)
                .map_err(|_| TrustError::Store("stored key is invalid".into()))?,
            revoked: false,
        };
        let verified = verify_approval(package, approval, &key, now)?;
        if approval.body.policy_revision != current_policy as u64 {
            return Err(TrustError::InvalidApproval(format!(
                "approval policy revision {} does not match current revision {current_policy}",
                approval.body.policy_revision
            )));
        }
        let approval_json =
            serde_json::to_vec(approval).map_err(|error| TrustError::Store(error.to_string()))?;
        let approval_id = hex::encode(Sha256::digest(&approval_json));
        tx.execute(
            "INSERT OR IGNORE INTO approvals(approval_id, key_id, adapter_id, version, package_sha256, policy_revision, issued_at, expires_at, signed_approval_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![approval_id, approval.key_id, approval.body.adapter_id, approval.body.version, verified.package_sha256, approval.body.policy_revision as i64, approval.body.issued_at_unix as i64, verified.expires_at_unix as i64, String::from_utf8(approval_json).map_err(|error| TrustError::Store(error.to_string()))?],
        )
        .map_err(store_error)?;
        for permission in &approval.body.permissions {
            let grant_id = grant_id(&approval_id, permission);
            tx.execute(
                "INSERT OR IGNORE INTO permission_grants(grant_id, approval_id, permission) VALUES (?1, ?2, ?3)",
                params![grant_id, approval_id, permission],
            )
            .map_err(store_error)?;
        }
        let count = approval.body.permissions.len();
        tx.commit().map_err(store_error)?;
        Ok(count)
    }

    pub fn authorize(
        &self,
        package: &PackageArtifact,
        permission: &str,
        now: u64,
    ) -> Result<(), TrustError> {
        let digest = hex::encode(package_digest(package)?);
        let conn = self.connect()?;
        let row: Option<AuthorizationRow> = conn
            .query_row(
                "SELECT a.signed_approval_json, k.public_key, g.revoked_at, k.revoked_at, a.policy_revision, p.revision
                 FROM permission_grants g
                 JOIN approvals a ON a.approval_id = g.approval_id
                 JOIN trusted_keys k ON k.key_id = a.key_id
                 JOIN adapter_policy p ON p.singleton = 1
                 WHERE a.adapter_id = ?1
                   AND a.version = ?2
                   AND a.package_sha256 = ?3
                   AND g.permission = ?4
                   AND a.expires_at > ?5
                   AND g.revoked_at IS NULL
                   AND k.revoked_at IS NULL
                   AND a.policy_revision = p.revision
                 ORDER BY a.expires_at DESC
                 LIMIT 1",
                params![package.manifest.id, package.manifest.version, digest, permission, now as i64],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            )
            .optional()
            .map_err(store_error)?;
        let Some((
            signed_json,
            public_bytes,
            grant_revoked_at,
            key_revoked_at,
            approval_policy,
            current_policy,
        )) = row
        else {
            return Err(TrustError::PermissionDenied);
        };
        if grant_revoked_at.is_some()
            || key_revoked_at.is_some()
            || approval_policy != current_policy
        {
            return Err(TrustError::PermissionDenied);
        }
        let signed: SignedApproval = serde_json::from_str(&signed_json).map_err(|_| {
            TrustError::InvalidApproval("stored signed approval is malformed".into())
        })?;
        let public_key: [u8; 32] = public_bytes
            .try_into()
            .map_err(|_| TrustError::Store("stored key has invalid length".into()))?;
        let trusted = TrustedKey {
            id: signed.key_id.clone(),
            verifying_key: VerifyingKey::from_bytes(&public_key)
                .map_err(|_| TrustError::Store("stored key is invalid".into()))?,
            revoked: false,
        };
        let verified = verify_approval(package, &signed, &trusted, now)?;
        if signed.body.policy_revision != u64::try_from(current_policy).map_err(store_error)? {
            return Err(TrustError::PermissionDenied);
        }
        if !signed.body.permissions.iter().any(|p| p == permission) {
            return Err(TrustError::PermissionDenied);
        }
        let grant = PermissionGrant {
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: verified.package_sha256,
            permission: permission.to_owned(),
            expires_at_unix: verified.expires_at_unix,
            revoked: false,
        };
        authorize(&grant, package, permission, now)
    }

    pub fn list_grants(&self, now: u64) -> Result<Vec<GrantRecord>, TrustError> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT g.grant_id, a.adapter_id, a.version, a.package_sha256, g.permission, a.key_id, a.expires_at, g.revoked_at, k.revoked_at FROM permission_grants g JOIN approvals a ON a.approval_id = g.approval_id JOIN trusted_keys k ON k.key_id = a.key_id ORDER BY a.adapter_id, a.version, g.permission")
            .map_err(store_error)?;
        let rows = stmt
            .query_map([], |row| {
                let expires_at = row.get::<_, i64>(6)?.max(0) as u64;
                Ok(GrantRecord {
                    grant_id: row.get(0)?,
                    adapter_id: row.get(1)?,
                    version: row.get(2)?,
                    package_sha256: row.get(3)?,
                    permission: row.get(4)?,
                    key_id: row.get(5)?,
                    expires_at_unix: expires_at,
                    revoked: row.get::<_, Option<i64>>(7)?.is_some()
                        || row.get::<_, Option<i64>>(8)?.is_some(),
                    expired: expires_at <= now,
                })
            })
            .map_err(store_error)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(store_error)
    }

    pub fn revoke_grant(&self, id: &str, now: u64) -> Result<bool, TrustError> {
        if now > i64::MAX as u64 {
            return Err(TrustError::Store(
                "time exceeds SQLite integer range".into(),
            ));
        }
        let conn = self.connect()?;
        let changed = conn
            .execute(
                "UPDATE permission_grants SET revoked_at = COALESCE(revoked_at, ?2) WHERE grant_id = ?1",
                params![id, now as i64],
            )
            .map_err(store_error)?;
        if changed == 0 {
            return Err(TrustError::PermissionDenied);
        }
        Ok(true)
    }
}

fn grant_id(approval_id: &str, permission: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"waseemos-permission-grant-v1\0");
    digest.update(approval_id.as_bytes());
    digest.update((permission.len() as u64).to_be_bytes());
    digest.update(permission.as_bytes());
    hex::encode(digest.finalize())
}

fn store_error(error: impl std::fmt::Display) -> TrustError {
    TrustError::Store(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{package_digest, AdapterManifest};
    use ed25519_dalek::{Signer, SigningKey};
    use std::collections::BTreeMap;

    fn signed_package(signing: &SigningKey) -> (PackageArtifact, SignedApproval) {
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
        let body = crate::ApprovalBody {
            schema_version: 1,
            adapter_id: package.manifest.id.clone(),
            version: package.manifest.version.clone(),
            package_sha256: hex::encode(package_digest(&package).unwrap()),
            permissions: package.manifest.permissions.clone(),
            policy_revision: 1,
            issued_at_unix: 10,
            expires_at_unix: 1000,
        };
        let signature_hex =
            hex::encode(signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes());
        let approval = SignedApproval {
            key_id: trusted_key_id(&signing.verifying_key().to_bytes()),
            body,
            signature_hex,
        };
        (package, approval)
    }

    #[test]
    fn trusted_key_approval_and_permission_survive_reopen_and_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adapters/trust.db");
        let signing = SigningKey::from_bytes(&[19; 32]);
        let public_hex = hex::encode(signing.verifying_key().to_bytes());
        let store = TrustStore::open(&path).unwrap();
        let key = store.trust_key(&public_hex, "fixture signer", 1).unwrap();
        let (package, approval) = signed_package(&signing);
        assert_eq!(store.install_approval(&package, &approval, 20).unwrap(), 1);
        store.authorize(&package, "calendar.read", 30).unwrap();
        drop(store);

        let reopened = TrustStore::open(&path).unwrap();
        assert_eq!(reopened.list_keys().unwrap().len(), 1);
        assert_eq!(reopened.list_grants(30).unwrap().len(), 1);
        let grant_id = reopened.list_grants(30).unwrap()[0].grant_id.clone();
        reopened.revoke_grant(&grant_id, 35).unwrap();
        assert_eq!(
            reopened.authorize(&package, "calendar.read", 36),
            Err(TrustError::PermissionDenied)
        );
        assert!(reopened.list_grants(36).unwrap()[0].revoked);
        reopened
            .revoke_key(&key.key_id, "signing key retired", 40)
            .unwrap();
        assert_eq!(
            reopened.authorize(&package, "calendar.read", 41),
            Err(TrustError::PermissionDenied)
        );
        assert!(reopened.list_grants(41).unwrap()[0].revoked);
    }

    #[test]
    fn unknown_key_and_expired_approval_are_rejected_without_grants() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrustStore::open(dir.path().join("trust.db")).unwrap();
        let signing = SigningKey::from_bytes(&[23; 32]);
        let (package, approval) = signed_package(&signing);
        assert_eq!(
            store.install_approval(&package, &approval, 20),
            Err(TrustError::UnknownKey)
        );
        store
            .trust_key(
                &hex::encode(signing.verifying_key().to_bytes()),
                "fixture",
                1,
            )
            .unwrap();
        assert!(store.install_approval(&package, &approval, 1000).is_err());
        assert!(store.list_grants(20).unwrap().is_empty());
    }

    #[test]
    fn advancing_policy_invalidates_old_grants_and_requires_newly_signed_approval() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrustStore::open(dir.path().join("trust.db")).unwrap();
        let signing = SigningKey::from_bytes(&[29; 32]);
        let (package, approval) = signed_package(&signing);
        store
            .trust_key(
                &hex::encode(signing.verifying_key().to_bytes()),
                "fixture",
                1,
            )
            .unwrap();
        store.install_approval(&package, &approval, 20).unwrap();
        store.authorize(&package, "calendar.read", 30).unwrap();
        assert_eq!(store.advance_policy(2, 31).unwrap(), 2);
        assert_eq!(
            store.authorize(&package, "calendar.read", 32),
            Err(TrustError::PermissionDenied)
        );
        assert!(store.install_approval(&package, &approval, 33).is_err());

        let mut body = approval.body.clone();
        body.policy_revision = 2;
        let refreshed = SignedApproval {
            key_id: approval.key_id,
            signature_hex: hex::encode(
                signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes(),
            ),
            body,
        };
        store.install_approval(&package, &refreshed, 34).unwrap();
        store.authorize(&package, "calendar.read", 35).unwrap();
        assert!(store.advance_policy(2, 36).is_err());
        assert!(store.advance_policy(1, 36).is_err());
    }
}
