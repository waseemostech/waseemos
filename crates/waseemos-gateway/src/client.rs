//! Gateway RPC client shared by CLI and terminal UI.
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_types::WaseemError;
#[derive(Clone)]
pub struct GatewayClient {
    url: String,
    token: Option<String>,
    password: Option<String>,
    /// Per-message idle timeout (resets on any incoming frame). Defaults to 300s.
    idle_timeout: std::time::Duration,
}
impl GatewayClient {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.into(),
            token: None,
            password: None,
            idle_timeout: std::time::Duration::from_secs(300),
        }
    }
    pub fn with_auth(mut self, token: Option<String>, password: Option<String>) -> Self {
        self.token = token;
        self.password = password;
        self
    }
    /// Align the client's per-message idle timeout with the configured server
    /// `response_timeout_secs` plus a small grace margin.
    pub fn with_idle_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }
    pub fn from_config(config: &waseemos_config::WaseemosConfig) -> Self {
        let host = match config.gateway.bind.as_str() {
            "loopback" | "0.0.0.0" | "localhost" => "127.0.0.1",
            "::" => "[::1]",
            host => host,
        };
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.into()
        };
        let url = waseemos_config::env_compat::var("WASEEMOS_GATEWAY_URL")
            .unwrap_or_else(|_| format!("ws://{host}:{}/ws", config.gateway.port));
        let idle_timeout =
            std::time::Duration::from_secs(config.agent.response_timeout_secs.saturating_add(30));
        Self::new(&url).with_idle_timeout(idle_timeout).with_auth(
            config
                .gateway
                .auth
                .token
                .clone()
                .or_else(|| waseemos_config::env_compat::var("WASEEMOS_GATEWAY_TOKEN").ok()),
            config
                .gateway
                .auth
                .password
                .clone()
                .or_else(|| waseemos_config::env_compat::var("WASEEMOS_GATEWAY_PASSWORD").ok()),
        )
    }
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, WaseemError> {
        self.request_with_events(method, params, |_| Ok(())).await
    }
    pub async fn request_with_events(
        &self,
        method: &str,
        params: Value,
        mut on_event: impl FnMut(&Value) -> Result<(), WaseemError>,
    ) -> Result<Value, WaseemError> {
        let connection =
            tokio::time::timeout(std::time::Duration::from_secs(10), connect_async(&self.url))
                .await
                .map_err(|_| WaseemError::Gateway("Connection timed out".into()))?
                .map_err(|e| WaseemError::Gateway(e.to_string()))?;
        let (mut socket, _) = connection;
        let connect_id = uuid::Uuid::new_v4().to_string();
        socket.send(Message::Text(json!({"id":connect_id,"method":"connect","params":{"token":self.token,"password":self.password}}).to_string().into())).await.map_err(ws_error)?;
        let id = uuid::Uuid::new_v4().to_string();
        let mut connected = false;
        loop {
            let incoming = tokio::time::timeout(self.idle_timeout, socket.next())
                .await
                .map_err(|_| WaseemError::Gateway("Gateway response timed out".into()))?;
            let message = incoming
                .ok_or_else(|| {
                    WaseemError::Gateway("Gateway closed before returning a result".into())
                })?
                .map_err(ws_error)?;
            match message {
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(&text)?;
                    if value["method"].is_string() {
                        on_event(&value)?;
                        continue;
                    }
                    let expected = if connected { &id } else { &connect_id };
                    if value["id"].as_str() != Some(expected.as_str()) {
                        continue;
                    }
                    if let Some(error) = value.get("error").filter(|v| !v.is_null()) {
                        return Err(WaseemError::Gateway(
                            error["message"].as_str().unwrap_or("RPC failed").into(),
                        ));
                    }
                    if value["ok"] != true {
                        return Err(WaseemError::Gateway("Malformed gateway response".into()));
                    }
                    if connected {
                        let _ = socket.close(None).await;
                        return Ok(value["result"].clone());
                    }
                    connected = true;
                    socket
                        .send(Message::Text(
                            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .map_err(ws_error)?;
                }
                Message::Ping(data) => socket.send(Message::Pong(data)).await.map_err(ws_error)?,
                Message::Close(_) => {
                    return Err(WaseemError::Gateway(
                        "Gateway closed before completing the request".into(),
                    ))
                }
                _ => {}
            }
        }
    }
    pub async fn send_agent_message(
        &self,
        message: &str,
        model: Option<String>,
        thinking: Option<&str>,
        session: &str,
    ) -> Result<(), WaseemError> {
        use std::io::Write;
        let mut params = json!({"message":message,"session_id":session});
        if let Some(thinking) = thinking {
            params["thinking"] = json!(thinking);
        }
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        self.request_with_events("agent.send", params, |event| {
            if event["method"] == "agent.delta" {
                if let Some(delta) = event["params"]["delta"].as_str() {
                    let mut out = std::io::stdout().lock();
                    out.write_all(delta.as_bytes())?;
                    out.flush()?;
                }
            }
            Ok(())
        })
        .await?;
        println!();
        Ok(())
    }
}
fn ws_error(error: tokio_tungstenite::tungstenite::Error) -> WaseemError {
    WaseemError::Gateway(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_config_aligns_idle_timeout_with_server_response_deadline() {
        let mut config = waseemos_config::WaseemosConfig::default();
        config.agent.response_timeout_secs = 120;
        let client = GatewayClient::from_config(&config);
        assert_eq!(client.idle_timeout, std::time::Duration::from_secs(150));
        let client = client.with_idle_timeout(std::time::Duration::from_secs(7));
        assert_eq!(client.idle_timeout, std::time::Duration::from_secs(7));
    }
}
