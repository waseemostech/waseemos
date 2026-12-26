//! `waseemos doctor` binary contract tests (`W-P1-18`): configured bind/port
//! probing, truthful port-in-use reporting and non-zero exit codes on failure.

use std::{io::Write, net::TcpListener, process::Command};

fn run_doctor(home: &std::path::Path, config_json: &str) -> (bool, String, String) {
    let config_path = home.join("waseemos.json");
    let mut file = std::fs::File::create(&config_path).unwrap();
    file.write_all(config_json.as_bytes()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_waseemos"))
        .env("WASEEMOS_HOME", home)
        .arg("--config")
        .arg(&config_path)
        .arg("doctor")
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

#[test]
fn doctor_succeeds_on_free_loopback_port_and_reports_bind_ip() {
    let home = tempfile::tempdir().unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config =
        format!(r#"{{"gateway":{{"bind":"loopback","port":{port},"auth":{{"mode":"none"}}}}}}"#);
    let (ok, stdout, stderr) = run_doctor(home.path(), &config);
    assert!(ok, "doctor should succeed: stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("Available"), "{stdout}");
    assert!(
        stdout.contains(&format!("Port {port} on 127.0.0.1")),
        "{stdout}"
    );
}

#[test]
fn doctor_fails_non_zero_when_configured_port_is_in_use() {
    let home = tempfile::tempdir().unwrap();
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let config =
        format!(r#"{{"gateway":{{"bind":"loopback","port":{port},"auth":{{"mode":"none"}}}}}}"#);
    let (ok, stdout, stderr) = run_doctor(home.path(), &config);
    assert!(
        !ok,
        "doctor must fail non-zero when port is occupied: {stdout} {stderr}"
    );
    assert!(stdout.contains("In Use"), "{stdout}");
    assert!(stderr.contains("unavailable"), "{stderr}");
}

#[test]
fn doctor_fails_non_zero_on_invalid_config() {
    let home = tempfile::tempdir().unwrap();
    let (ok, _stdout, stderr) = run_doctor(
        home.path(),
        r#"{"agent":{"max_rounds":0},"gateway":{"auth":{"mode":"none"}}}"#,
    );
    assert!(!ok, "doctor must fail on invalid config: {stderr}");
    assert!(stderr.contains("max_rounds"), "{stderr}");
}

#[test]
fn doctor_fails_non_zero_on_non_loopback_without_auth() {
    let home = tempfile::tempdir().unwrap();
    let (ok, stdout, stderr) = run_doctor(
        home.path(),
        r#"{"gateway":{"bind":"0.0.0.0","port":18789,"auth":{"mode":"none"}}}"#,
    );
    assert!(
        !ok,
        "doctor must fail non-loopback without auth: {stdout} {stderr}"
    );
    assert!(
        stderr.contains("requires gateway.auth.mode") || stderr.contains("token or password"),
        "{stderr}"
    );
}

#[test]
fn doctor_fails_non_zero_on_invalid_bind_address() {
    let home = tempfile::tempdir().unwrap();
    let (ok, _stdout, stderr) = run_doctor(
        home.path(),
        r#"{"gateway":{"bind":"not-an-ip","port":18789,"auth":{"mode":"none"}}}"#,
    );
    assert!(!ok, "doctor must fail on invalid bind: {stderr}");
    assert!(
        stderr.contains("Invalid bind address") || stderr.contains("not a valid IP address"),
        "{stderr}"
    );
}

#[test]
fn doctor_validates_workspace_skills_and_reports_duplicates() {
    let home = tempfile::tempdir().unwrap();
    let workspace = home.path().join("workspace");
    let s1 = workspace.join("skills/a");
    let s2 = workspace.join("skills/b");
    std::fs::create_dir_all(&s1).unwrap();
    std::fs::create_dir_all(&s2).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let ws_json = workspace.to_string_lossy().replace('\\', "\\\\");
    let config = format!(
        r#"{{"agents":{{"defaults":{{"workspace":"{ws_json}"}}}},"gateway":{{"bind":"loopback","port":{port},"auth":{{"mode":"none"}}}}}}"#
    );
    let skill_text = "---\nname: dup\ndescription: Valid skill\n---\nInstructions.\n";
    std::fs::write(s1.join("SKILL.md"), skill_text).unwrap();
    let (ok, stdout, stderr) = run_doctor(home.path(), &config);
    assert!(
        ok,
        "valid skill should pass: stdout={stdout} stderr={stderr}"
    );
    assert!(stdout.contains("Workspace skills: 1 available"), "{stdout}");

    std::fs::write(s2.join("SKILL.md"), skill_text).unwrap();
    let (ok, _stdout, stderr) = run_doctor(home.path(), &config);
    assert!(!ok, "duplicate skill must fail doctor");
    assert!(stderr.contains("Duplicate skill name 'dup'"), "{stderr}");
}
