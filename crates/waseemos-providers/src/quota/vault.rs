//! Encrypted local vault for user-supplied free-tier provider API keys.
//!
//! Keys are encrypted at rest with AES-256-GCM under a key derived from
//! `WASEEMOS_VAULT_PASSPHRASE` via PBKDF2-HMAC-SHA256. The passphrase is never
//! written to disk, logged, or returned over RPC. A wrong passphrase fails
//! loudly instead of silently creating a new empty vault.

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use waseemos_types::WaseemError;

pub const VAULT_PASSPHRASE_ENV: &str = "WASEEMOS_VAULT_PASSPHRASE";
const KDF_ITERATIONS: u32 = 100_000;
const AAD: &[u8] = b"waseemos-free-tier-vault-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    kdf: String,
    iterations: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultPlaintext {
    keys: BTreeMap<String, String>,
}

/// Non-secret metadata for a stored key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    pub provider: String,
    /// Short HMAC-derived fingerprint; safe to display, not reversible.
    pub key_id: String,
}

pub struct Vault {
    path: PathBuf,
    salt: [u8; 16],
    key: [u8; 32],
    keys: BTreeMap<String, String>,
    writable: bool,
}

impl Vault {
    /// Open the vault at `path`, creating an empty one if the file does not exist.
    pub fn open(path: PathBuf, passphrase: &str) -> Result<Self, WaseemError> {
        if passphrase.trim().is_empty() {
            return Err(WaseemError::Config(format!(
                "Set {VAULT_PASSPHRASE_ENV} to a non-empty passphrase before managing free-tier keys"
            )));
        }
        if path.exists() {
            let bytes = std::fs::read(&path).map_err(|error| {
                WaseemError::Config(format!("Failed to read key vault: {error}"))
            })?;
            let file: VaultFile = serde_json::from_slice(&bytes).map_err(|error| {
                WaseemError::Config(format!("Failed to parse key vault: {error}"))
            })?;
            if file.version != 1 || file.kdf != "pbkdf2-hmac-sha256" {
                return Err(WaseemError::Config("Unsupported key vault format".into()));
            }
            let salt = decode_fixed::<16>(&file.salt, "vault salt")?;
            let nonce = decode_fixed::<12>(&file.nonce, "vault nonce")?;
            let key = derive_key(passphrase, &salt, file.iterations);
            let ciphertext = BASE64
                .decode(&file.ciphertext)
                .map_err(|_| WaseemError::Config("Invalid key vault ciphertext".into()))?;
            let cipher = Aes256Gcm::new_from_slice(&key)
                .map_err(|_| WaseemError::Config("Invalid AES key".into()))?;
            let plaintext = cipher
                .decrypt(
                    &Nonce::try_from(&nonce[..])
                        .map_err(|_| WaseemError::Config("Invalid nonce length".into()))?,
                    Payload {
                        msg: &ciphertext,
                        aad: AAD,
                    },
                )
                .map_err(|_| {
                    WaseemError::Config(
                        "Key vault decryption failed: wrong passphrase or corrupted vault".into(),
                    )
                })?;
            let data: VaultPlaintext = serde_json::from_slice(&plaintext)
                .map_err(|_| WaseemError::Config("Key vault plaintext is corrupted".into()))?;
            Ok(Self {
                path,
                salt,
                key,
                keys: data.keys,
                writable: true,
            })
        } else {
            let mut salt = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut salt);
            let key = derive_key(passphrase, &salt, KDF_ITERATIONS);
            Ok(Self {
                path,
                salt,
                key,
                keys: BTreeMap::new(),
                writable: true,
            })
        }
    }

    /// Open the default vault (`~/.waseemos/free-tier-vault.json`) using the passphrase from env.
    pub fn from_env() -> Result<Self, WaseemError> {
        let passphrase = std::env::var(VAULT_PASSPHRASE_ENV).unwrap_or_default();
        Self::open(default_vault_path(), &passphrase)
    }

    /// Open the vault in `data_dir` without manual setup.
    ///
    /// `WASEEMOS_VAULT_PASSPHRASE` wins when set. Otherwise a random 256-bit
    /// passphrase is generated once and kept in `<data_dir>/vault.passphrase`
    /// with owner-only permissions (0600 on Unix), so saving a key from the
    /// Web UI works out of the box while the vault file stays encrypted.
    pub fn open_local(data_dir: &Path) -> Result<Self, WaseemError> {
        let env_passphrase = std::env::var(VAULT_PASSPHRASE_ENV).ok();
        Self::open_local_with(data_dir, env_passphrase.as_deref())
    }

    fn open_local_with(data_dir: &Path, env_passphrase: Option<&str>) -> Result<Self, WaseemError> {
        let vault_path = data_dir.join("free-tier-vault.json");
        if let Some(passphrase) = env_passphrase.filter(|value| !value.trim().is_empty()) {
            return Self::open(vault_path, passphrase);
        }
        let pass_path = data_dir.join("vault.passphrase");
        let existing = std::fs::read_to_string(&pass_path).ok();
        let passphrase = match existing.as_deref().map(str::trim) {
            Some(value) if value.len() >= 32 => value.to_owned(),
            _ => {
                let mut bytes = [0u8; 32];
                rand::thread_rng().fill_bytes(&mut bytes);
                let generated = hex::encode(bytes);
                write_private_file(&pass_path, generated.as_bytes())?;
                generated
            }
        };
        Self::open(vault_path, &passphrase)
    }

    /// In-memory vault used when no passphrase is configured; writing keys is
    /// refused by `QuotaRouter::set_key` until the passphrase env var is set.
    pub fn ephemeral() -> Self {
        let mut salt = [0u8; 16];
        let mut passphrase = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut salt);
        rand::thread_rng().fill_bytes(&mut passphrase);
        let key = derive_key(&hex::encode(passphrase), &salt, 1_000);
        Self {
            path: default_vault_path(),
            salt,
            key,
            keys: BTreeMap::new(),
            writable: false,
        }
    }

    pub fn get(&self, provider: &str) -> Option<&str> {
        self.keys.get(provider).map(String::as_str)
    }

    pub fn set(&mut self, provider: &str, api_key: &str) -> Result<(), WaseemError> {
        validate_provider_name(provider)?;
        let trimmed = api_key.trim();
        if trimmed.is_empty() || trimmed.len() > 4096 {
            return Err(WaseemError::Config(
                "api_key must be 1..=4096 non-blank characters".into(),
            ));
        }
        self.keys.insert(provider.to_owned(), trimmed.to_owned());
        Ok(())
    }

    pub fn remove(&mut self, provider: &str) -> bool {
        self.keys.remove(provider).is_some()
    }

    pub fn entries(&self) -> Vec<VaultEntry> {
        self.keys
            .keys()
            .map(|provider| VaultEntry {
                provider: provider.clone(),
                key_id: key_fingerprint(&self.salt, provider),
            })
            .collect()
    }

    pub fn is_writable(&self) -> bool {
        self.writable
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Encrypt and atomically persist the vault with owner-only permissions.
    pub fn save(&self) -> Result<(), WaseemError> {
        let plaintext = serde_json::to_vec(&VaultPlaintext {
            keys: self.keys.clone(),
        })
        .map_err(|error| WaseemError::Config(format!("Failed to serialize key vault: {error}")))?;
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let cipher = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| WaseemError::Config("Invalid AES key".into()))?;
        let ciphertext = cipher
            .encrypt(
                &Nonce::try_from(&nonce_bytes[..])
                    .map_err(|_| WaseemError::Config("Invalid nonce length".into()))?,
                Payload {
                    msg: &plaintext,
                    aad: AAD,
                },
            )
            .map_err(|_| WaseemError::Config("Failed to encrypt key vault".into()))?;
        let file = VaultFile {
            version: 1,
            kdf: "pbkdf2-hmac-sha256".into(),
            iterations: KDF_ITERATIONS,
            salt: BASE64.encode(self.salt),
            nonce: BASE64.encode(nonce_bytes),
            ciphertext: BASE64.encode(ciphertext),
        };
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| {
            WaseemError::Config(format!("Failed to create temporary vault file: {error}"))
        })?;
        use std::io::Write;
        temporary
            .write_all(&serde_json::to_vec_pretty(&file).map_err(|error| {
                WaseemError::Config(format!("Failed to serialize vault envelope: {error}"))
            })?)
            .and_then(|()| temporary.write_all(b"\n"))
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|error| WaseemError::Config(format!("Failed to write key vault: {error}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o600))
                .map_err(|error| {
                    WaseemError::Config(format!("Failed to restrict vault permissions: {error}"))
                })?;
        }
        temporary.persist(&self.path).map_err(|error| {
            WaseemError::Config(format!("Failed to persist key vault: {}", error.error))
        })?;
        Ok(())
    }
}

pub fn default_vault_path() -> PathBuf {
    waseemos_config::paths::waseemos_home().join("free-tier-vault.json")
}

/// Atomically write an owner-only file (0600 on Unix; inherited directory ACLs on Windows).
fn write_private_file(path: &Path, contents: &[u8]) -> Result<(), WaseemError> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| WaseemError::Config(format!("Failed to create private file: {error}")))?;
    temporary
        .write_all(contents)
        .and_then(|()| temporary.write_all(b"\n"))
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| WaseemError::Config(format!("Failed to write private file: {error}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o600))
            .map_err(|error| {
                WaseemError::Config(format!(
                    "Failed to restrict private file permissions: {error}"
                ))
            })?;
    }
    temporary.persist(path).map_err(|error| {
        WaseemError::Config(format!("Failed to persist private file: {}", error.error))
    })?;
    Ok(())
}

pub fn validate_provider_name(name: &str) -> Result<(), WaseemError> {
    let valid = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if valid {
        Ok(())
    } else {
        Err(WaseemError::Config(
            "provider must be 1..=64 ASCII letters, digits, '-' or '_'".into(),
        ))
    }
}

fn derive_key(passphrase: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    // PBKDF2-HMAC-SHA256 (RFC 8018), one block for a 32-byte output.
    let mut key = [0u8; 32];
    let mut mac =
        Hmac::<Sha256>::new_from_slice(passphrase.as_bytes()).expect("HMAC accepts any key length");
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u = mac.finalize().into_bytes();
    key.copy_from_slice(&u);
    for _ in 1..iterations {
        let mut mac = Hmac::<Sha256>::new_from_slice(passphrase.as_bytes())
            .expect("HMAC accepts any key length");
        mac.update(&u);
        u = mac.finalize().into_bytes();
        for (dest, source) in key.iter_mut().zip(u.iter()) {
            *dest ^= *source;
        }
    }
    key
}

fn decode_fixed<const N: usize>(value: &str, label: &str) -> Result<[u8; N], WaseemError> {
    let bytes = BASE64
        .decode(value)
        .map_err(|_| WaseemError::Config(format!("Invalid {label} encoding")))?;
    bytes
        .try_into()
        .map_err(|_| WaseemError::Config(format!("Invalid {label} length")))
}

fn key_fingerprint(salt: &[u8], provider: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(salt).expect("HMAC accepts any key length");
    mac.update(provider.as_bytes());
    hex::encode(&mac.finalize().into_bytes()[..4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_round_trip_rejects_wrong_passphrase_and_never_leaks_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("free-tier-vault.json");
        let mut vault = Vault::open(path.clone(), "correct horse battery staple").unwrap();
        vault.set("groq", "gsk_canary_secret_123456").unwrap();
        vault.save().unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("gsk_canary_secret_123456"));
        assert!(Vault::open(path.clone(), "wrong").is_err());

        let reopened = Vault::open(path, "correct horse battery staple").unwrap();
        assert_eq!(reopened.get("groq"), Some("gsk_canary_secret_123456"));
        let entries = reopened.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].provider, "groq");
        assert!(!entries[0].key_id.contains("canary"));
    }

    #[test]
    fn local_vault_works_without_manual_passphrase_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_local_with(dir.path(), None).unwrap();
        assert!(vault.is_writable());
        vault
            .set("openrouter", "sk-or-v1-canary-secret-123456")
            .unwrap();
        vault.save().unwrap();
        let passphrase = std::fs::read_to_string(dir.path().join("vault.passphrase")).unwrap();
        assert!(passphrase.trim().len() >= 32);
        let raw = std::fs::read_to_string(dir.path().join("free-tier-vault.json")).unwrap();
        assert!(!raw.contains("sk-or-v1-canary-secret-123456"));
        let reopened = Vault::open_local_with(dir.path(), None).unwrap();
        assert_eq!(
            reopened.get("openrouter"),
            Some("sk-or-v1-canary-secret-123456")
        );
        // An explicit environment passphrase takes precedence, so it cannot
        // silently decrypt a vault created with the local passphrase file.
        assert!(Vault::open_local_with(dir.path(), Some("explicit passphrase")).is_err());
        let fresh = tempfile::tempdir().unwrap();
        let explicit = Vault::open_local_with(fresh.path(), Some("explicit passphrase")).unwrap();
        assert!(explicit.is_writable());
        assert!(!fresh.path().join("vault.passphrase").exists());
    }

    #[test]
    fn vault_validates_provider_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().join("vault.json"), "passphrase").unwrap();
        assert!(vault.set("../escape", "key").is_err());
        assert!(vault.set("groq", "   ").is_err());
        assert!(vault.set("groq", "valid-key").is_ok());
        assert!(vault.remove("groq"));
        assert!(!vault.remove("groq"));
    }
}
