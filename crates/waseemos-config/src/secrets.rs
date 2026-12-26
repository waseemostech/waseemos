//! Optional file-mounted gateway secret for container deployments.
use std::{io::Read, path::Path};
use waseemos_types::WaseemError;

/// Read one bounded UTF-8 token, allowing a trailing newline. Never include the
/// token or file content in an error. Permissions are managed by the secret mount.
pub fn read_gateway_token(path: &Path) -> Result<String, WaseemError> {
    let mut content = String::new();
    std::fs::File::open(path)?
        .take(4097)
        .read_to_string(&mut content)?;
    let token = content.trim_end_matches(['\r', '\n']);
    if content.len() > 4096 || token.is_empty() || token.chars().any(char::is_whitespace) {
        return Err(WaseemError::Config(
            "Gateway secret must contain a single non-empty token of at most 4096 bytes".into(),
        ));
    }
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_mounted_secret_and_rejects_invalid_content_without_disclosure() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("token");
        std::fs::write(&path, "actual-private-token\r\n").unwrap();
        assert_eq!(read_gateway_token(&path).unwrap(), "actual-private-token");
        for input in ["", "secret token", "secret\nsecond", &"x".repeat(4097)] {
            std::fs::write(&path, input).unwrap();
            let error = read_gateway_token(&path).unwrap_err().to_string();
            assert!(!error.contains("secret token"));
            assert!(!error.contains("secret\nsecond"));
        }
        assert!(read_gateway_token(&root.path().join("missing")).is_err());
    }
}
