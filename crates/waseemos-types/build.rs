use std::{env, process::Command};
fn main() {
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rerun-if-env-changed=GIT_COMMIT");
    println!("cargo:rerun-if-changed=build.rs");
    let seconds = match env::var("SOURCE_DATE_EPOCH") {
        Ok(value) => value
            .parse::<u64>()
            .expect("SOURCE_DATE_EPOCH must be Unix seconds"),
        // Source builds without release metadata must be byte-stable. Release
        // jobs can provide the commit timestamp explicitly.
        Err(env::VarError::NotPresent) => 0,
        Err(error) => panic!("Unable to read SOURCE_DATE_EPOCH: {error}"),
    };
    // BuildInfo::from_env renders this as RFC 3339 via chrono; values beyond
    // year 9999 would panic at runtime instead of failing the build clearly.
    assert!(
        seconds <= 253_402_300_799,
        "SOURCE_DATE_EPOCH must not exceed 9999-12-31T23:59:59Z"
    );
    println!("cargo:rustc-env=WASEEM_BUILD_SECONDS={seconds}");
    let rustc = env::var_os("RUSTC").expect("Cargo provides RUSTC");
    let output = Command::new(rustc)
        .arg("--version")
        .output()
        .expect("Read compiler version");
    assert!(output.status.success(), "Compiler version command failed");
    println!(
        "cargo:rustc-env=WASEEM_RUST_VERSION={}",
        String::from_utf8(output.stdout)
            .expect("Compiler version is UTF-8")
            .trim()
    );
    println!(
        "cargo:rustc-env=WASEEM_BUILD_TARGET={}",
        env::var("TARGET").expect("Cargo provides target")
    );
    if let Ok(commit) = env::var("GIT_COMMIT") {
        if !commit.is_empty() {
            println!("cargo:rustc-env=WASEEM_GIT_COMMIT={commit}");
        }
    }
}
