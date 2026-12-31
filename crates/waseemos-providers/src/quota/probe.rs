//! Live quota probes using official provider endpoints and documented headers.
//!
//! No quota number is invented: when a provider does not expose remaining quota
//! on its probe endpoint, the corresponding fields stay `None` and only key
//! validity, latency and status are reported.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use waseemos_types::WaseemError;
use waseemos_utils::secrets::{bound_body, scrub_secrets};

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_DETAIL_BYTES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaStatus {
    Healthy,
    RateLimited,
    InvalidCredentials,
    Unreachable,
    NoKey,
}

impl QuotaStatus {
    pub fn is_usable(self) -> bool {
        matches!(self, Self::Healthy)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStyle {
    Bearer,
    GoogleKey,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct ProbeSpec {
    pub provider: &'static str,
    pub label: &'static str,
    pub url: &'static str,
    pub auth: AuthStyle,
    /// Official console where a user can create their own free-tier key.
    pub console_url: &'static str,
    pub free_tier_available: bool,
}

/// Verified official endpoints with documented quota or key-validity responses.
pub const PROBE_CATALOG: &[ProbeSpec] = &[
    ProbeSpec {
        provider: "openrouter",
        label: "OpenRouter",
        url: "https://openrouter.ai/api/v1/key",
        auth: AuthStyle::Bearer,
        console_url: "https://openrouter.ai/keys",
        free_tier_available: true,
    },
    ProbeSpec {
        provider: "groq",
        label: "GroqCloud",
        url: "https://api.groq.com/openai/v1/models",
        auth: AuthStyle::Bearer,
        console_url: "https://console.groq.com/keys",
        free_tier_available: true,
    },
    ProbeSpec {
        provider: "gemini",
        label: "Google AI Studio",
        url: "https://generativelanguage.googleapis.com/v1beta/models",
        auth: AuthStyle::GoogleKey,
        console_url: "https://aistudio.google.com/apikey",
        free_tier_available: true,
    },
    ProbeSpec {
        provider: "cerebras",
        label: "Cerebras",
        url: "https://api.cerebras.ai/v1/models",
        auth: AuthStyle::Bearer,
        console_url: "https://cloud.cerebras.ai/",
        free_tier_available: true,
    },
    ProbeSpec {
        provider: "ollama",
        label: "Local Ollama",
        url: "http://127.0.0.1:11434/api/tags",
        auth: AuthStyle::None,
        console_url: "https://ollama.com/download",
        free_tier_available: true,
    },
];

/// Secret-free snapshot returned over RPC and shown in the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub provider: String,
    pub endpoint: String,
    pub status: QuotaStatus,
    pub remaining_requests: Option<u64>,
    pub limit_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub limit_tokens: Option<u64>,
    pub reset_secs: Option<u64>,
    pub latency_ms: u64,
    pub checked_at: u64,
    pub detail: Option<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Probe an official endpoint with a bounded timeout and return a secret-free snapshot.
pub async fn probe(
    client: &reqwest::Client,
    provider: &str,
    endpoint: &str,
    auth: AuthStyle,
    api_key: Option<&str>,
) -> QuotaSnapshot {
    let started = Instant::now();
    let mut snapshot = QuotaSnapshot {
        provider: provider.to_owned(),
        endpoint: endpoint.to_owned(),
        status: QuotaStatus::NoKey,
        remaining_requests: None,
        limit_requests: None,
        remaining_tokens: None,
        limit_tokens: None,
        reset_secs: None,
        latency_ms: 0,
        checked_at: now_secs(),
        detail: None,
    };
    let key = api_key.map(str::trim).filter(|key| !key.is_empty());
    if auth != AuthStyle::None && key.is_none() {
        snapshot.detail = Some("No API key configured".into());
        return snapshot;
    }
    let mut request = client.get(endpoint);
    match auth {
        AuthStyle::Bearer => {
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
        }
        AuthStyle::GoogleKey => {
            if let Some(key) = key {
                request = request.header("x-goog-api-key", key);
            }
        }
        AuthStyle::None => {}
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            let message = format!("{error}");
            snapshot.status = QuotaStatus::Unreachable;
            snapshot.detail = Some(sanitize(&message, key));
            snapshot.latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            return snapshot;
        }
    };
    snapshot.status = match response.status().as_u16() {
        200..=299 => QuotaStatus::Healthy,
        401 | 403 => QuotaStatus::InvalidCredentials,
        429 => QuotaStatus::RateLimited,
        _ => QuotaStatus::Unreachable,
    };
    let headers = response.headers().clone();
    let remaining_requests = header_u64(&headers, "x-ratelimit-remaining-requests");
    let limit_requests = header_u64(&headers, "x-ratelimit-limit-requests");
    let remaining_tokens = header_u64(&headers, "x-ratelimit-remaining-tokens");
    let limit_tokens = header_u64(&headers, "x-ratelimit-limit-tokens");
    let reset_secs = header_duration(&headers, "retry-after")
        .or_else(|| header_duration(&headers, "x-ratelimit-reset-tokens"))
        .or_else(|| header_duration(&headers, "x-ratelimit-reset-requests"));
    let body_bytes = response.bytes().await.unwrap_or_default();
    let body_text = String::from_utf8_lossy(&body_bytes);
    let body = bound_body(&body_text, 2048);
    if provider == "openrouter" && snapshot.status == QuotaStatus::Healthy {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
            let data = &value["data"];
            if let (Some(limit), Some(usage)) = (data["limit"].as_u64(), data["usage"].as_u64()) {
                snapshot.limit_requests = Some(limit);
                snapshot.remaining_requests = Some(limit.saturating_sub(usage));
            }
            if let Some(free_tier) = data["is_free_tier"].as_bool() {
                snapshot.detail = Some(if free_tier {
                    "OpenRouter free tier".into()
                } else {
                    "OpenRouter paid account".into()
                });
            }
        }
    }
    if snapshot.remaining_requests.is_none() {
        snapshot.remaining_requests = remaining_requests;
    }
    if snapshot.limit_requests.is_none() {
        snapshot.limit_requests = limit_requests;
    }
    snapshot.remaining_tokens = remaining_tokens;
    snapshot.limit_tokens = limit_tokens;
    snapshot.reset_secs = reset_secs;
    if snapshot.detail.is_none() && snapshot.status != QuotaStatus::Healthy {
        let detail = bound_body(body.trim(), MAX_DETAIL_BYTES);
        if !detail.is_empty() {
            snapshot.detail = Some(sanitize(detail, key));
        }
    }
    snapshot.latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    snapshot
}

fn sanitize(text: &str, key: Option<&str>) -> String {
    let mut out = scrub_secrets(text, key);
    out = waseemos_utils::secrets::scrub_telegram_token_urls(&out);
    bound_body(&out, MAX_DETAIL_BYTES).to_owned()
}

fn header_u64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<u64>().ok())
}

/// Parse Groq-style reset durations (`2m59.56s`, `7.66s`, `120ms`) or plain seconds.
fn header_duration(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u64> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(secs) = value.parse::<u64>() {
        return Some(secs);
    }
    let lower = value.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0;
    let mut total = 0.0_f64;
    let mut matched = false;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
            index += 1;
        }
        if index == start {
            return None;
        }
        let number = lower[start..index].parse::<f64>().ok()?;
        let unit_start = index;
        while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
            index += 1;
        }
        let multiplier = match &lower[unit_start..index] {
            "ms" => 0.001,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        total += number * multiplier;
        matched = true;
    }
    if !matched || !total.is_finite() || total < 0.0 {
        None
    } else {
        Some(total.ceil() as u64)
    }
}

pub fn http_client() -> Result<reqwest::Client, WaseemError> {
    reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .user_agent("waseemos-quota-router/0.1")
        .build()
        .map_err(|error| {
            WaseemError::Config(format!("Failed to build quota probe client: {error}"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderMap;

    #[test]
    fn parses_reset_durations() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "2m59.56s".parse().unwrap());
        assert_eq!(header_duration(&headers, "retry-after"), Some(180));
        headers.insert("retry-after", "7.66s".parse().unwrap());
        assert_eq!(header_duration(&headers, "retry-after"), Some(8));
        headers.insert("retry-after", "120ms".parse().unwrap());
        assert_eq!(header_duration(&headers, "retry-after"), Some(1));
        headers.insert("retry-after", "30".parse().unwrap());
        assert_eq!(header_duration(&headers, "retry-after"), Some(30));
    }

    #[test]
    fn sanitizes_api_key_from_error_detail() {
        let secret = "gsk_canary_secret_abcdef123456";
        let detail = format!("request to https://api.example/v1/models?key={secret} failed");
        let out = sanitize(&detail, Some(secret));
        assert!(!out.contains("canary_secret"));
        assert!(out.contains("[redacted]"));
    }
}
