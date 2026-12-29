//! Restricted WASI Preview 1 command host for approved adapter packages.
//!
//! Each invocation gets a fresh Wasmtime store, no inherited environment,
//! arguments, files, sockets, or host capabilities. JSON request bytes arrive
//! on stdin and bounded response bytes are captured from stdout. Permissions
//! are checked against the exact installed package before guest execution.
use crate::{
    load_package_directory, package_digest, store::TrustStore, PackageArtifact, TrustError,
};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{
    p1,
    p2::pipe::{MemoryInputPipe, MemoryOutputPipe},
    WasiCtx,
};

pub const MAX_WASM_MODULE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_WASM_REQUEST_BYTES: usize = 1024 * 1024;
pub const MAX_WASM_RESPONSE_BYTES: usize = 1024 * 1024;
pub const DEFAULT_WASM_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_WASM_FUEL: u64 = 10_000_000;
pub const MAX_WASM_MEMORY_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_WASM_FUEL: u64 = 100_000_000;
pub const MAX_CACHED_WASM_MODULES: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct WasmLimits {
    pub fuel: u64,
    pub memory_bytes: usize,
    pub request_bytes: usize,
    pub response_bytes: usize,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            fuel: DEFAULT_WASM_FUEL,
            memory_bytes: DEFAULT_WASM_MEMORY_BYTES,
            request_bytes: MAX_WASM_REQUEST_BYTES,
            response_bytes: MAX_WASM_RESPONSE_BYTES,
        }
    }
}

struct ModuleCache {
    order: VecDeque<String>,
    entries: HashMap<String, Arc<wasmtime::Module>>,
}

pub struct WasmHost {
    engine: Engine,
    limits: WasmLimits,
    modules: Mutex<ModuleCache>,
}

impl WasmHost {
    pub fn new(limits: WasmLimits) -> Result<Self, TrustError> {
        if limits.fuel == 0
            || limits.fuel > MAX_WASM_FUEL
            || limits.memory_bytes < 64 * 1024
            || limits.memory_bytes > MAX_WASM_MEMORY_BYTES
            || limits.request_bytes == 0
            || limits.response_bytes == 0
            || limits.request_bytes > MAX_WASM_REQUEST_BYTES
            || limits.response_bytes > MAX_WASM_RESPONSE_BYTES
        {
            return Err(TrustError::Runtime("invalid WASM resource limits".into()));
        }
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(runtime_error)?;
        Ok(Self {
            engine,
            limits,
            modules: Mutex::new(ModuleCache {
                order: VecDeque::new(),
                entries: HashMap::new(),
            }),
        })
    }

    pub fn invoke(
        &self,
        package_root: &Path,
        trust: &TrustStore,
        permission: &str,
        request: &[u8],
        now: u64,
    ) -> Result<Vec<u8>, TrustError> {
        let package = load_package_directory(package_root)?;
        self.invoke_loaded(&package, trust, permission, request, now)
    }

    /// Execute an already-loaded package after validating its target, digest,
    /// and current exact-version permission grant against `trust`.
    pub fn invoke_loaded(
        &self,
        package: &PackageArtifact,
        trust: &TrustStore,
        permission: &str,
        request: &[u8],
        now: u64,
    ) -> Result<Vec<u8>, TrustError> {
        if request.len() > self.limits.request_bytes {
            return Err(TrustError::Runtime(
                "WASM request exceeds configured limit".into(),
            ));
        }
        if package.manifest.target != "wasm32-wasip1" {
            return Err(TrustError::Runtime(format!(
                "unsupported WASM target {} (expected wasm32-wasip1)",
                package.manifest.target
            )));
        }
        trust.authorize(package, permission, now)?;
        let module_bytes = package
            .files
            .get(&package.manifest.entrypoint)
            .ok_or_else(|| TrustError::InvalidPackage("WASM entrypoint is missing".into()))?;
        if module_bytes.len() > MAX_WASM_MODULE_BYTES {
            return Err(TrustError::Runtime("WASM module exceeds 16 MiB".into()));
        }
        let digest = hex::encode(package_digest(package)?);
        self.execute(&digest, module_bytes, request)
    }

    fn execute(
        &self,
        digest: &str,
        module_bytes: &[u8],
        request: &[u8],
    ) -> Result<Vec<u8>, TrustError> {
        let cached = self
            .modules
            .lock()
            .map_err(|error| TrustError::Runtime(format!("WASM module cache lock: {error}")))?
            .entries
            .get(digest)
            .cloned();
        let module = match cached {
            Some(module) => module,
            None => {
                let compiled = Arc::new(
                    wasmtime::Module::from_binary(&self.engine, module_bytes)
                        .map_err(runtime_error)?,
                );
                let mut cache = self.modules.lock().map_err(|error| {
                    TrustError::Runtime(format!("WASM module cache lock: {error}"))
                })?;
                if let Some(existing) = cache.entries.get(digest).cloned() {
                    existing
                } else {
                    while cache.entries.len() >= MAX_CACHED_WASM_MODULES {
                        if let Some(oldest) = cache.order.pop_front() {
                            cache.entries.remove(&oldest);
                        } else {
                            break;
                        }
                    }
                    cache.order.push_back(digest.to_owned());
                    cache.entries.insert(digest.to_owned(), compiled.clone());
                    compiled
                }
            }
        };
        for import in module.imports() {
            if import.module() != "wasi_snapshot_preview1" || import.name() == "poll_oneoff" {
                return Err(TrustError::Runtime(format!(
                    "WASM import {}::{} is not allowed",
                    import.module(),
                    import.name()
                )));
            }
        }
        let stdin = MemoryInputPipe::new(request.to_vec());
        let stdout = MemoryOutputPipe::new(self.limits.response_bytes);
        let stderr = MemoryOutputPipe::new(64 * 1024);
        let mut wasi = WasiCtx::builder();
        wasi.stdin(stdin)
            .stdout(stdout.clone())
            .stderr(stderr.clone());
        let limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.memory_bytes)
            .table_elements(10_000)
            .memories(1)
            .tables(16)
            .instances(1)
            .build();
        let mut store = Store::new(
            &self.engine,
            WasmStoreState {
                wasi: wasi.build_p1(),
                limits,
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(self.limits.fuel).map_err(runtime_error)?;
        let mut linker = wasmtime::Linker::new(&self.engine);
        p1::add_to_linker_sync(&mut linker, |state: &mut WasmStoreState| &mut state.wasi)
            .map_err(runtime_error)?;
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(runtime_error)?;
        let start = instance
            .get_typed_func::<(), ()>(&mut store, "_start")
            .map_err(|_| {
                TrustError::Runtime("WASM module must export a no-argument _start".into())
            })?;
        if let Err(error) = start.call(&mut store, ()) {
            let tail = sanitize_stderr(&stderr.contents());
            return Err(if tail.is_empty() {
                runtime_error(error)
            } else {
                TrustError::Runtime(format!("{error} (stderr: {tail})"))
            });
        }
        let output = stdout.contents().to_vec();
        if output.len() > self.limits.response_bytes {
            return Err(TrustError::Runtime(
                "WASM response exceeds configured limit".into(),
            ));
        }
        if output.is_empty() {
            return Err(TrustError::Runtime(
                "WASM adapter returned no response".into(),
            ));
        }
        Ok(output)
    }
}

struct WasmStoreState {
    wasi: wasmtime_wasi::p1::WasiP1Ctx,
    limits: StoreLimits,
}

fn sanitize_stderr(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let cleaned: String = text
        .chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= 512 {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(512).collect()
    }
}

fn runtime_error(error: impl std::fmt::Display) -> TrustError {
    TrustError::Runtime(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{trusted_key_id, AdapterManifest, ApprovalBody, PackageArtifact, SignedApproval};
    use ed25519_dalek::{Signer, SigningKey};
    use std::{collections::BTreeMap, fs};

    fn approved_package(root: &Path, module: &[u8]) -> TrustStore {
        fs::create_dir_all(root).unwrap();
        let package = PackageArtifact {
            manifest: AdapterManifest {
                schema_version: 1,
                id: "example.wasm-host".into(),
                version: "1.0.0".into(),
                api_version: 1,
                target: "wasm32-wasip1".into(),
                entrypoint: "module.wasm".into(),
                capabilities: vec!["test.run".into()],
                permissions: vec!["test.run".into()],
            },
            files: BTreeMap::from([("module.wasm".into(), module.to_vec())]),
        };
        fs::write(
            root.join("adapter.json"),
            serde_json::to_vec(&package.manifest).unwrap(),
        )
        .unwrap();
        fs::write(root.join("module.wasm"), module).unwrap();
        let trust = TrustStore::open(root.with_extension("db")).unwrap();
        let signing = SigningKey::from_bytes(&[54; 32]);
        trust
            .trust_key(
                &hex::encode(signing.verifying_key().to_bytes()),
                "fixture",
                1,
            )
            .unwrap();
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
            key_id: trusted_key_id(&signing.verifying_key().to_bytes()),
            signature_hex: hex::encode(
                signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes(),
            ),
            body,
        };
        trust.install_approval(&package, &approval, 3).unwrap();
        trust
    }

    #[test]
    fn wasi_request_round_trip_and_fuel_exhaustion_are_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let wasm = wat::parse_str(r#"(module
              (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1)
              (data (i32.const 32) "{\"ok\":true}")
              (func (export "_start")
                i32.const 0 i32.const 32 i32.store
                i32.const 4 i32.const 11 i32.store
                i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop))"#).unwrap();
        let trust = approved_package(dir.path().join("good").as_path(), &wasm);
        let host = WasmHost::new(WasmLimits::default()).unwrap();
        let response = host
            .invoke(
                &dir.path().join("good"),
                &trust,
                "test.run",
                br#"{"x":1}"#,
                4,
            )
            .unwrap();
        assert_eq!(response, br#"{"ok":true}"#);
        let repeated = host
            .invoke(
                &dir.path().join("good"),
                &trust,
                "test.run",
                br#"{"x":2}"#,
                4,
            )
            .unwrap();
        assert_eq!(repeated, response);
        assert_eq!(host.modules.lock().unwrap().entries.len(), 1);

        let loop_wasm = wat::parse_str("(module (func (export \"_start\") (loop br 0)))").unwrap();
        let loop_trust = approved_package(dir.path().join("loop").as_path(), &loop_wasm);
        let low_fuel = WasmHost::new(WasmLimits {
            fuel: 1_000,
            ..WasmLimits::default()
        })
        .unwrap();
        assert!(low_fuel
            .invoke(&dir.path().join("loop"), &loop_trust, "test.run", b"{}", 4)
            .is_err());
    }

    #[test]
    fn ungranted_permission_and_unknown_network_import_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let wasm = wat::parse_str(
            r#"(module
              (import "wasi_snapshot_preview1" "sock_open" (func (param i32 i32 i32) (result i32)))
              (func (export "_start")))"#,
        )
        .unwrap();
        let trust = approved_package(dir.path().join("net").as_path(), &wasm);
        let host = WasmHost::new(WasmLimits::default()).unwrap();
        assert!(matches!(
            host.invoke(&dir.path().join("net"), &trust, "network.http", b"{}", 4),
            Err(TrustError::PermissionDenied)
        ));
        assert!(host
            .invoke(&dir.path().join("net"), &trust, "test.run", b"{}", 4)
            .is_err());

        let wait_wasm = wat::parse_str(
            r#"(module
              (import "wasi_snapshot_preview1" "poll_oneoff" (func (param i32 i32 i32 i32) (result i32)))
              (func (export "_start")))"#,
        )
        .unwrap();
        let wait_trust = approved_package(dir.path().join("wait").as_path(), &wait_wasm);
        assert!(host
            .invoke(&dir.path().join("wait"), &wait_trust, "test.run", b"{}", 4)
            .is_err());
    }

    #[test]
    fn module_cache_evicts_oldest_entry_fifo_and_surfaces_stderr_on_trap() {
        let dir = tempfile::tempdir().unwrap();
        let host = WasmHost::new(WasmLimits::default()).unwrap();
        let mut digests = Vec::new();
        for index in 0..=MAX_CACHED_WASM_MODULES {
            let payload = format!(r#"{{"n":{index}}}"#);
            let wat_payload = payload.replace('"', r#"\""#);
            let wat_src = format!(
                r#"(module
                  (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
                  (memory (export "memory") 1)
                  (data (i32.const 32) "{wat_payload}")
                  (func (export "_start")
                    i32.const 0 i32.const 32 i32.store
                    i32.const 4 i32.const {} i32.store
                    i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop))"#,
                payload.len()
            );
            let wasm = wat::parse_str(wat_src).unwrap();
            let root = dir.path().join(format!("m{index}"));
            let trust = approved_package(&root, &wasm);
            let package = load_package_directory(&root).unwrap();
            digests.push(hex::encode(package_digest(&package).unwrap()));
            let out = host
                .invoke_loaded(&package, &trust, "test.run", b"{}", 4)
                .unwrap();
            assert_eq!(out, payload.as_bytes());
        }
        {
            let cache = host.modules.lock().unwrap();
            assert_eq!(cache.entries.len(), MAX_CACHED_WASM_MODULES);
            assert!(!cache.entries.contains_key(&digests[0]));
            assert!(cache.entries.contains_key(digests.last().unwrap()));
        }

        let trap_wasm = wat::parse_str(
            r#"(module
              (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1)
              (data (i32.const 32) "boom-detail")
              (func (export "_start")
                i32.const 0 i32.const 32 i32.store
                i32.const 4 i32.const 11 i32.store
                i32.const 2 i32.const 0 i32.const 1 i32.const 8 call $write drop
                unreachable))"#,
        )
        .unwrap();
        let trap_root = dir.path().join("trap");
        let trap_trust = approved_package(&trap_root, &trap_wasm);
        let err = host
            .invoke(&trap_root, &trap_trust, "test.run", b"{}", 4)
            .unwrap_err();
        assert!(err.to_string().contains("boom-detail"), "{err}");
    }
}
