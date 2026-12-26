//! Environment variable lookup with legacy `WASEEMBOT_*` fallback.
//!
//! Primary variables use the `WASEEMOS_` prefix. When a `WASEEMOS_*` key is
//! unset, a matching legacy `WASEEMBOT_*` key is consulted so existing
//! deployments keep their environment configuration after the rename.

use std::{env, ffi::OsString};

fn legacy_key(key: &str) -> Option<String> {
    key.strip_prefix("WASEEMOS_")
        .filter(|suffix| !suffix.is_empty())
        .map(|suffix| format!("WASEEMBOT_{suffix}"))
}

pub fn var_os(key: &str) -> Option<OsString> {
    env::var_os(key).or_else(|| legacy_key(key).and_then(env::var_os))
}

pub fn var(key: &str) -> Result<String, env::VarError> {
    match env::var(key) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => {
            legacy_key(key).map_or(Err(env::VarError::NotPresent), env::var)
        }
        Err(other) => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_env_wins_and_legacy_is_fallback() {
        // Unique key names keep these assertions parallel-safe.
        let new_k = "WASEEMOS_UNIT_ENV_COMPAT_PRIMARY";
        let legacy_k = "WASEEMBOT_UNIT_ENV_COMPAT_PRIMARY";
        env::remove_var(new_k);
        env::remove_var(legacy_k);
        assert!(var(new_k).is_err());

        env::set_var(legacy_k, "legacy-value");
        assert_eq!(var(new_k).unwrap(), "legacy-value");
        assert_eq!(var_os(new_k).unwrap(), "legacy-value");

        env::set_var(new_k, "new-value");
        assert_eq!(var(new_k).unwrap(), "new-value");
        assert_eq!(var_os(new_k).unwrap(), "new-value");

        env::remove_var(new_k);
        env::remove_var(legacy_k);
        assert!(var(new_k).is_err());
    }
}
