use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolvedGatewayAuthMode {
    None,
    Token,
    Password,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedGatewayAuth {
    pub mode: ResolvedGatewayAuthMode,
    pub token: Option<String>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayAuthResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>, // "none" | "token" | "password"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectAuth {
    pub token: Option<String>,
    pub password: Option<String>,
}

fn safe_equal(provided: &str, expected: &str) -> bool {
    // Verify fixed-length tags so token/password comparisons do not short-circuit.
    let mut signer = Hmac::<Sha256>::new_from_slice(b"waseemos gateway credential comparison")
        .expect("HMAC accepts any key length");
    signer.update(expected.as_bytes());
    let tag = signer.finalize().into_bytes();
    let mut verifier = Hmac::<Sha256>::new_from_slice(b"waseemos gateway credential comparison")
        .expect("HMAC accepts any key length");
    verifier.update(provided.as_bytes());
    verifier.verify_slice(&tag).is_ok()
}

pub fn resolve_gateway_auth(
    mode_config: Option<String>,
    token_config: Option<String>,
    password_config: Option<String>,
) -> ResolvedGatewayAuth {
    let token =
        token_config.or_else(|| waseemos_config::env_compat::var("WASEEMOS_GATEWAY_TOKEN").ok());
    let password = password_config
        .or_else(|| waseemos_config::env_compat::var("WASEEMOS_GATEWAY_PASSWORD").ok());

    let mode = match mode_config.as_deref() {
        Some("password") => ResolvedGatewayAuthMode::Password,
        Some("token") => ResolvedGatewayAuthMode::Token,
        Some("none") => ResolvedGatewayAuthMode::None,
        _ => {
            if password.is_some() {
                ResolvedGatewayAuthMode::Password
            } else if token.is_some() {
                ResolvedGatewayAuthMode::Token
            } else {
                ResolvedGatewayAuthMode::None
            }
        }
    };

    ResolvedGatewayAuth {
        mode,
        token,
        password,
    }
}

pub fn assert_gateway_auth_configured(auth: &ResolvedGatewayAuth) -> Result<(), &'static str> {
    if auth.mode == ResolvedGatewayAuthMode::Token
        && auth
            .token
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        return Err("gateway auth mode is token, but no token was configured (set gateway.auth.token or WASEEMOS_GATEWAY_TOKEN)");
    }
    if auth.mode == ResolvedGatewayAuthMode::Password
        && auth
            .password
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
    {
        return Err("gateway auth mode is password, but no password was configured");
    }
    Ok(())
}

/// Resolve a `connect` frame against the configured gateway credential mode.
/// Transport-level checks (Origin/Host matching, loopback-only unauthenticated
/// access) are enforced by the HTTP/WebSocket handlers before this runs.
pub fn authorize_gateway_connect(
    auth: &ResolvedGatewayAuth,
    connect_auth: Option<&ConnectAuth>,
) -> GatewayAuthResult {
    if auth.mode == ResolvedGatewayAuthMode::None {
        return GatewayAuthResult {
            ok: true,
            method: Some("none".to_string()),
            reason: None,
        };
    }

    if auth.mode == ResolvedGatewayAuthMode::Token {
        let auth_token = match &auth.token {
            Some(t) => t,
            None => {
                return GatewayAuthResult {
                    ok: false,
                    method: None,
                    reason: Some("token_missing_config".to_string()),
                };
            }
        };

        let provided_token = match connect_auth.and_then(|c| c.token.as_ref()) {
            Some(t) => t,
            None => {
                return GatewayAuthResult {
                    ok: false,
                    method: None,
                    reason: Some("token_missing".to_string()),
                };
            }
        };

        if !safe_equal(auth_token, provided_token) {
            return GatewayAuthResult {
                ok: false,
                method: None,
                reason: Some("token_mismatch".to_string()),
            };
        }

        return GatewayAuthResult {
            ok: true,
            method: Some("token".to_string()),
            reason: None,
        };
    }

    if auth.mode == ResolvedGatewayAuthMode::Password {
        let auth_password = match &auth.password {
            Some(p) => p,
            None => {
                return GatewayAuthResult {
                    ok: false,
                    method: None,
                    reason: Some("password_missing_config".to_string()),
                };
            }
        };

        let provided_password = match connect_auth.and_then(|c| c.password.as_deref()) {
            Some(p) => p,
            None => {
                return GatewayAuthResult {
                    ok: false,
                    method: None,
                    reason: Some("password_missing".to_string()),
                };
            }
        };

        if !safe_equal(provided_password, auth_password) {
            return GatewayAuthResult {
                ok: false,
                method: None,
                reason: Some("password_mismatch".to_string()),
            };
        }

        return GatewayAuthResult {
            ok: true,
            method: Some("password".to_string()),
            reason: None,
        };
    }

    GatewayAuthResult {
        ok: false,
        method: None,
        reason: Some("unauthorized".to_string()),
    }
}

/// Limit unauthenticated loopback services to genuine loopback Host headers too,
/// preventing a browser from using a rebound attacker-controlled hostname.
pub(crate) fn local_host_header(headers: &HeaderMap) -> bool {
    headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.parse::<axum::http::uri::Authority>().ok())
        .is_some_and(|h| {
            h.host() == "localhost"
                || h.host()
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
}

#[cfg(test)]
mod host_tests {
    use super::*;

    fn headers(host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("host", host.parse().unwrap());
        headers
    }

    #[test]
    fn host_must_be_actual_loopback() {
        for (value, expected) in [
            ("localhost:18789", true),
            ("127.0.0.1:18789", true),
            ("[::1]:18789", true),
            ("127.example.org:18789", false),
            ("example.org", false),
        ] {
            assert_eq!(local_host_header(&headers(value)), expected, "{value}");
        }
    }

    #[test]
    fn connect_auth_resolves_token_password_and_none_modes() {
        let none = resolve_gateway_auth(Some("none".into()), None, None);
        assert!(authorize_gateway_connect(&none, None).ok);

        let token = resolve_gateway_auth(Some("token".into()), Some("s3cret".into()), None);
        assert!(
            authorize_gateway_connect(
                &token,
                Some(&ConnectAuth {
                    token: Some("s3cret".into()),
                    password: None,
                })
            )
            .ok
        );
        let mismatch = authorize_gateway_connect(
            &token,
            Some(&ConnectAuth {
                token: Some("wrong".into()),
                password: None,
            }),
        );
        assert!(!mismatch.ok);
        assert_eq!(mismatch.reason.as_deref(), Some("token_mismatch"));

        let password = resolve_gateway_auth(None, None, Some("pw".into()));
        assert_eq!(password.mode, ResolvedGatewayAuthMode::Password);
        assert!(
            authorize_gateway_connect(
                &password,
                Some(&ConnectAuth {
                    token: None,
                    password: Some("pw".into()),
                })
            )
            .ok
        );

        let missing = authorize_gateway_connect(&token, None);
        assert_eq!(missing.reason.as_deref(), Some("token_missing"));
    }
}
