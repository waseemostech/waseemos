//! Track real official-client login work without returning or exporting account tokens.
use serde_json::{json, Value};
use tokio::{sync::Mutex, task::JoinHandle};
use waseemos_types::WaseemError;
pub struct LoginController {
    task: Mutex<Option<JoinHandle<Result<String, String>>>>,
}
impl Default for LoginController {
    fn default() -> Self {
        Self {
            task: Mutex::new(None),
        }
    }
}
impl LoginController {
    pub async fn status(&self) -> Value {
        let mut task = self.task.lock().await;
        if task.as_ref().is_some_and(|task| !task.is_finished()) {
            return json!({"status":"login_running","message":"Official Codex browser login is running. Complete sign-in in your browser."});
        }
        if let Some(done) = task.take() {
            if let Ok(Err(error)) = done.await {
                return json!({"status":"signed_out","message":error});
            }
        }
        drop(task);
        match waseemos_providers::login::status().await {
            Ok(message) => json!({"status":"signed_in","message":message}),
            Err(message) => json!({"status":"signed_out","message":message}),
        }
    }
    pub async fn start(&self) -> Result<Value, WaseemError> {
        let mut task = self.task.lock().await;
        if task.as_ref().is_some_and(|task| !task.is_finished()) {
            return Ok(json!({"running":true,"message":"Official Codex login is already running"}));
        }
        if let Some(old) = task.take() {
            let _ = old.await;
        }
        if let Ok(message) = waseemos_providers::login::status().await {
            return Ok(json!({"running":false,"message":message}));
        }
        *task = Some(tokio::spawn(waseemos_providers::login::login()));
        Ok(
            json!({"running":true,"message":"Started official Codex login. Complete sign-in in your default browser, then check status."}),
        )
    }
    pub async fn cancel(&self) {
        if let Some(task) = self.task.lock().await.take() {
            task.abort();
            let _ = task.await;
        }
    }
}
impl Drop for LoginController {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().take() {
            task.abort();
        }
    }
}
