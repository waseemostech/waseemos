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
    pub allow_tailscale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayAuthResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>, // "none" | "token" | "password" | "tailscale" | "device-token"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectAuth {
    pub token: Option<String>,
    pub password: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TailscaleUser {
    pub login: String,
    pub name: String,
    pub profile_pic: Option<String>,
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

fn is_loopback_address(ip: Option<&str>) -> bool {
    let ip = match ip {
        Some(i) => i,
        None => return false,
    };
    if ip == "127.0.0.1" {
        return true;
    }
    if ip.starts_with("127.") {
        return true;
    }
    if ip == "::1" {
        return true;
    }
    if ip.starts_with("::ffff:127.") {
        return true;
    }
    false
}

fn get_host_name(host_header: Option<&str>) -> String {
    let host = host_header.unwrap_or("").trim().to_lowercase();
    if host.is_empty() {
        return "".to_string();
    }
    if host.starts_with('[') {
        if let Some(end) = host.find(']') {
            return host[1..end].to_string();
        }
    }
    let parts: Vec<&str> = host.split(':').collect();
    parts.first().unwrap_or(&"").to_string()
}

fn is_local_direct_request(headers: &HeaderMap, remote_addr: Option<&str>) -> bool {
    if !is_loopback_address(remote_addr) {
        return false;
    }

    let host_header = headers.get("host").and_then(|h| h.to_str().ok());
    let host = get_host_name(host_header);
    let host_is_local = host == "localhost" || host == "127.0.0.1" || host == "::1";
    let host_is_tailscale_serve = host.ends_with(".ts.net");

    let has_forwarded = headers.contains_key("x-forwarded-for")
        || headers.contains_key("x-real-ip")
        || headers.contains_key("x-forwarded-host");

    (host_is_local || host_is_tailscale_serve) && !has_forwarded
}

fn get_tailscale_user(headers: &HeaderMap) -> Option<TailscaleUser> {
    let login = headers.get("tailscale-user-login")?.to_str().ok()?.trim();
    if login.is_empty() {
        return None;
    }

    let name_raw = headers
        .get("tailscale-user-name")
        .and_then(|h| h.to_str().ok());
    let profile_pic = headers
        .get("tailscale-user-profile-pic")
        .and_then(|h| h.to_str().ok());

    let name = match name_raw {
        Some(n) if !n.trim().is_empty() => n.trim().to_string(),
        _ => login.to_string(),
    };

    let pic_str = profile_pic
        .filter(|p| !p.trim().is_empty())
        .map(|p| p.trim().to_string());

    Some(TailscaleUser {
        login: login.to_string(),
        name,
        profile_pic: pic_str,
    })
}

fn has_tailscale_proxy_headers(headers: &HeaderMap) -> bool {
    headers.contains_key("x-forwarded-for")
        && headers.contains_key("x-forwarded-proto")
        && headers.contains_key("x-forwarded-host")
}

fn is_tailscale_proxy_request(headers: &HeaderMap, remote_addr: Option<&str>) -> bool {
    is_loopback_address(remote_addr) && has_tailscale_proxy_headers(headers)
}

pub fn resolve_gateway_auth(
    mode_config: Option<String>,
    token_config: Option<String>,
    password_config: Option<String>,
    allow_tailscale_config: Option<bool>,
    tailscale_mode: Option<String>,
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

    let allow_tailscale = allow_tailscale_config.unwrap_or_else(|| {
        tailscale_mode.as_deref() == Some("serve") && mode != ResolvedGatewayAuthMode::Password
    });

    ResolvedGatewayAuth {
        mode,
        token,
        password,
        allow_tailscale,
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

pub async fn authorize_gateway_connect(
    auth: &ResolvedGatewayAuth,
    connect_auth: Option<&ConnectAuth>,
    headers: &HeaderMap,
    remote_addr: Option<&str>,
) -> GatewayAuthResult {
    let local_direct = is_local_direct_request(headers, remote_addr);

    if auth.allow_tailscale && !local_direct {
        let tailscale_user = get_tailscale_user(headers);
        let tailscale_proxy = is_tailscale_proxy_request(headers, remote_addr);

        if let (Some(u), true) = (&tailscale_user, tailscale_proxy) {
            return GatewayAuthResult {
                ok: true,
                method: Some("tailscale".to_string()),
                user: Some(u.login.clone()),
                reason: None,
            };
        }

        if auth.mode == ResolvedGatewayAuthMode::None {
            if tailscale_user.is_none() {
                return GatewayAuthResult {
                    ok: false,
                    method: None,
                    user: None,
                    reason: Some("tailscale_user_missing".to_string()),
                };
            }
            if !tailscale_proxy {
                return GatewayAuthResult {
                    ok: false,
                    method: None,
                    user: None,
                    reason: Some("tailscale_proxy_missing".to_string()),
                };
            }
        }
    }

    if auth.mode == ResolvedGatewayAuthMode::None {
        return GatewayAuthResult {
            ok: true,
            method: Some("none".to_string()),
            user: None,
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
                    user: None,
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
                    user: None,
                    reason: Some("token_missing".to_string()),
                };
            }
        };

        if !safe_equal(auth_token, provided_token) {
            return GatewayAuthResult {
                ok: false,
                method: None,
                user: None,
                reason: Some("token_mismatch".to_string()),
            };
        }

        return GatewayAuthResult {
            ok: true,
            method: Some("token".to_string()),
            user: None,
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
                    user: None,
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
                    user: None,
                    reason: Some("password_missing".to_string()),
                };
            }
        };

        if !safe_equal(provided_password, auth_password) {
            return GatewayAuthResult {
                ok: false,
                method: None,
                user: None,
                reason: Some("password_mismatch".to_string()),
            };
        }

        return GatewayAuthResult {
            ok: true,
            method: Some("password".to_string()),
            user: None,
            reason: None,
        };
    }

    GatewayAuthResult {
        ok: false,
        method: None,
        user: None,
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
    #[test]
    fn host_must_be_actual_loopback() {
        for (value, expected) in [
            ("localhost:18789", true),
            ("127.0.0.1:18789", true),
            ("[::1]:18789", true),
            ("127.example.org:18789", false),
            ("example.org", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("host", value.parse().unwrap());
            assert_eq!(local_host_header(&headers), expected, "{value}");
        }
    }
}
