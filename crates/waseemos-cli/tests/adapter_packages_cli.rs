use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use waseemos_adapters::{
    load_package_directory, package_digest, trusted_key_id, AdapterManifest, ApprovalBody,
    SignedApproval,
};

fn cli(home: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_waseemos"));
    command.env("WASEEMOS_HOME", home);
    command
}

#[test]
fn trusted_signed_package_installs_and_cli_reports_tampering() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let package_dir = temp.path().join("package");
    fs::create_dir_all(&package_dir).unwrap();
    let manifest = AdapterManifest {
        schema_version: 1,
        id: "example.cli-test".into(),
        version: "1.0.0".into(),
        api_version: 1,
        target: "wasm32-wasip1".into(),
        entrypoint: "module.wasm".into(),
        capabilities: vec!["calendar.read".into()],
        permissions: vec!["calendar.read".into()],
    };
    fs::write(
        package_dir.join("adapter.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let wasm = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 32) "{\"ok\":true}")
          (func (export "_start")
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 11 i32.store
            i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop))"#,
    )
    .unwrap();
    fs::write(package_dir.join("module.wasm"), &wasm).unwrap();
    let package = load_package_directory(&package_dir).unwrap();
    let signing = SigningKey::from_bytes(&[73; 32]);
    let key_id = trusted_key_id(&signing.verifying_key().to_bytes());
    let trusted = cli(&home)
        .args([
            "adapters",
            "trust",
            "keys",
            "add",
            "--public-key-hex",
            &hex::encode(signing.verifying_key().to_bytes()),
            "--expected-key-id",
            &key_id,
            "--label",
            "CLI integration fixture",
        ])
        .output()
        .unwrap();
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );

    let issued_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = ApprovalBody {
        schema_version: 1,
        adapter_id: manifest.id,
        version: manifest.version,
        package_sha256: hex::encode(package_digest(&package).unwrap()),
        permissions: manifest.permissions,
        policy_revision: 1,
        issued_at_unix: issued_at,
        expires_at_unix: issued_at + 3600,
    };
    let signature = signing.sign(&serde_json::to_vec(&body).unwrap());
    let approval = SignedApproval {
        key_id,
        signature_hex: hex::encode(signature.to_bytes()),
        body,
    };
    let approval_path = temp.path().join("approval.json");
    fs::write(&approval_path, serde_json::to_vec(&approval).unwrap()).unwrap();

    let installed = cli(&home)
        .args(["adapters", "packages", "install", "--package"])
        .arg(&package_dir)
        .arg("--approval")
        .arg(&approval_path)
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );

    let listed = cli(&home)
        .args(["adapters", "packages", "list"])
        .output()
        .unwrap();
    assert!(listed.status.success());
    let records: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["adapter_id"], json!("example.cli-test"));
    assert_eq!(records[0]["integrity_ok"], json!(true));

    let invoked = cli(&home)
        .args([
            "adapters",
            "packages",
            "run",
            "example.cli-test",
            "1.0.0",
            "--permission",
            "calendar.read",
            "--input-json",
            r#"{"hello":"world"}"#,
        ])
        .output()
        .unwrap();
    assert!(
        invoked.status.success(),
        "{}",
        String::from_utf8_lossy(&invoked.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&invoked.stdout).unwrap(),
        json!({"ok": true})
    );

    let digest_path = records[0]["path"].as_str().unwrap();
    fs::write(
        std::path::Path::new(digest_path).join("module.wasm"),
        b"tampered",
    )
    .unwrap();
    let relisted = cli(&home)
        .args(["adapters", "packages", "list"])
        .output()
        .unwrap();
    assert!(relisted.status.success());
    let records: serde_json::Value = serde_json::from_slice(&relisted.stdout).unwrap();
    assert_eq!(records[0]["integrity_ok"], json!(false));
}
