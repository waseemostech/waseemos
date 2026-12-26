//! CLI integration tests for honest `waseemos channels` subcommands (`W-P1-16`).

use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_waseemos"))
}

#[test]
fn channels_help_text_matches_real_behavior() {
    let login = bin()
        .args(["channels", "login", "--help"])
        .output()
        .unwrap();
    assert!(login.status.success());
    let text = String::from_utf8_lossy(&login.stdout);
    assert!(text.contains("status"), "login help: {text}");
    assert!(text.contains("QR"), "login help: {text}");

    let stop = bin().args(["channels", "stop", "--help"]).output().unwrap();
    assert!(stop.status.success());
    let text = String::from_utf8_lossy(&stop.stdout);
    assert!(text.contains("disconnect"), "stop help: {text}");
    assert!(text.contains("without logging out"), "stop help: {text}");

    let logout = bin()
        .args(["channels", "logout", "--help"])
        .output()
        .unwrap();
    assert!(logout.status.success());
    let text = String::from_utf8_lossy(&logout.stdout);
    assert!(text.contains("--confirm"), "logout help: {text}");
}

#[test]
fn channels_logout_refuses_non_logout_channels_and_requires_confirm_for_whatsapp() {
    let dir = tempfile::tempdir().unwrap();
    let tg = bin()
        .env("WASEEMOS_HOME", dir.path())
        .args(["channels", "logout", "telegram"])
        .output()
        .unwrap();
    assert!(!tg.status.success(), "telegram logout must fail non-zero");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&tg.stdout),
        String::from_utf8_lossy(&tg.stderr)
    );
    assert!(combined.contains("does not support logout"), "{combined}");
    assert!(combined.contains("channels stop telegram"), "{combined}");

    let wa = bin()
        .env("WASEEMOS_HOME", dir.path())
        .args(["channels", "logout", "whatsapp"])
        .output()
        .unwrap();
    assert!(
        !wa.status.success(),
        "whatsapp logout without --confirm must fail"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&wa.stdout),
        String::from_utf8_lossy(&wa.stderr)
    );
    assert!(combined.contains("--confirm"), "{combined}");
    assert!(combined.contains("channels stop whatsapp"), "{combined}");
}
