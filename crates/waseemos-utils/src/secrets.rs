//! Redact live credential material from error strings and log lines.
//!
//! Error `Display` from HTTP clients frequently embeds the full request URL,
//! including Telegram `/bot<TOKEN>/` path segments and BlueBubbles
//! `?password=<secret>` query parameters. This module provides a single
//! defense-in-depth scrubber used at error-construction sites.

/// Replace every non-empty occurrence of each secret (length >= `min_len`) in
/// `text` with `"[redacted]"`.
///
/// Secrets are replaced longest-first so a shorter secret that is a prefix of a
/// longer one never leaves a recognizable remainder. All occurrences are
/// replaced, not just the first.
pub fn scrub_secrets<'a>(text: &str, secrets: impl IntoIterator<Item = &'a str>) -> String {
    let min_len = 4;
    let mut unique: Vec<&str> = secrets.into_iter().filter(|s| s.len() >= min_len).collect();
    unique.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    unique.dedup();
    let mut out = text.to_owned();
    for secret in unique {
        if out.contains(secret) {
            out = out.replace(secret, "[redacted]");
        }
    }
    out
}

/// Scrub Telegram bot tokens embedded in API URLs (`/bot<TOKEN>/...`), even
/// when the caller cannot supply the token explicitly.
///
/// Telegram bot tokens have the shape `<digits>:<35 chars>`; this pattern is
/// intentionally conservative (requires the colon and >=20 following token
/// chars) to avoid mangling ordinary URLs or error text.
pub fn scrub_telegram_token_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Look for "/bot" followed by "<digits>:<token>"
        if bytes[i..].starts_with(b"/bot") {
            let mut j = i + 4;
            let digits_start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start && j < bytes.len() && bytes[j] == b':' {
                let mut k = j + 1;
                while k < bytes.len()
                    && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'-' || bytes[k] == b'_')
                {
                    k += 1;
                }
                if k - (j + 1) >= 20 {
                    out.push_str("/bot[redacted]");
                    i = k;
                    continue;
                }
            }
        }
        // Copy one UTF-8 character boundary safely.
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Bound an untrusted HTTP error body to `max_bytes` (on UTF-8 char boundaries).
pub fn bound_body(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Field names that carry credential material in configuration and API
/// snapshots. Single source of truth for both JSON redaction (RPC responses)
/// and value collection (log/error scrubbing).
pub const SECRET_FIELD_NAMES: &[&str] = &[
    "api_key",
    "default_secret",
    "api_password",
    "password",
    "token",
    "bot_token",
    "app_token",
    "websocket_password",
    "secret",
];

/// Recursively replace every non-null value stored under a
/// [`SECRET_FIELD_NAMES`] key with `"[redacted]"`.
pub fn redact_secret_fields(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            for (key, child) in object {
                if SECRET_FIELD_NAMES.contains(&key.as_str()) && !child.is_null() {
                    *child = serde_json::Value::String("[redacted]".into());
                } else {
                    redact_secret_fields(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_secret_fields(item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_all_occurrences_longest_first() {
        let text = "req https://host/bot123:AAH-CANARY-secret-9f8e7d6c/getMe failed with 123:AAH-CANARY-secret-9f8e7d6c";
        let out = scrub_secrets(text, ["123", "123:AAH-CANARY-secret-9f8e7d6c"]);
        assert!(!out.contains("AAH-CANARY-secret"));
        assert_eq!(out.matches("[redacted]").count(), 2);
    }

    #[test]
    fn ignores_short_or_empty_secrets() {
        assert_eq!(scrub_secrets("abc ab", ["", "ab", "x"]), "abc ab");
    }

    #[test]
    fn telegram_token_in_url_is_redacted() {
        let token = "123456789:AAH-CANARY-telegram-secret-9f8e7d6c";
        let url = format!("https://api.telegram.org/bot{token}/getMe: timeout");
        let out = scrub_telegram_token_urls(&url);
        assert!(!out.contains("AAH-CANARY"));
        assert!(out.contains("/bot[redacted]/getMe"));
    }

    #[test]
    fn telegram_pattern_preserves_short_non_token_paths() {
        let s = "https://api.telegram.org/bot123:short/getMe";
        assert_eq!(scrub_telegram_token_urls(s), s);
    }

    #[test]
    fn bounds_body_on_char_boundary() {
        assert_eq!(bound_body("abcdef", 3), "abc");
        assert_eq!(bound_body("aébc", 2), "a");
        assert_eq!(bound_body("short", 100), "short");
    }

    #[test]
    fn redact_secret_fields_masks_nested_credentials_and_keeps_null() {
        let mut value = serde_json::json!({
            "agent": {"model": "openai/gpt"},
            "providers": {"openai": {"api_key": "sk-live-secret", "base_url": "https://x"}},
            "channels": {"telegram": {"bot_token": "123:secret", "enabled": true}},
            "webhooks": {"default_secret": null},
            "list": [{"token": "abc"}]
        });
        redact_secret_fields(&mut value);
        assert_eq!(value["providers"]["openai"]["api_key"], "[redacted]");
        assert_eq!(value["providers"]["openai"]["base_url"], "https://x");
        assert_eq!(value["channels"]["telegram"]["bot_token"], "[redacted]");
        assert_eq!(value["agent"]["model"], "openai/gpt");
        assert!(value["webhooks"]["default_secret"].is_null());
        assert_eq!(value["list"][0]["token"], "[redacted]");
    }
}
