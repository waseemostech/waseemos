//! Provider form state; secret input is masked and never added to activity logs.
use serde_json::{json, Value};
#[derive(Clone)]
pub struct ProviderForm {
    pub name: String,
    pub fields: Vec<String>,
    pub focused: usize,
    pub editing: bool,
    pub auth_required: bool,
}
impl Default for ProviderForm {
    fn default() -> Self {
        Self {
            name: "ollama".into(),
            fields: vec![
                "ollama/qwen3:1.7b".into(),
                "http://127.0.0.1:11434".into(),
                String::new(),
                "ollama".into(),
                "OLLAMA_API_KEY".into(),
            ],
            focused: 0,
            editing: false,
            auth_required: false,
        }
    }
}
impl ProviderForm {
    pub fn select(row: &Value, model: &str) -> Self {
        let name = row["name"].as_str().unwrap_or("custom").to_string();
        Self {
            name: name.clone(),
            fields: vec![
                if model.starts_with(&format!("{name}/")) {
                    model.into()
                } else {
                    format!("{name}/")
                },
                row["base_url"].as_str().unwrap_or_default().into(),
                String::new(),
                row["api_format"]
                    .as_str()
                    .unwrap_or("openai-compatible")
                    .into(),
                row["api_key_env"].as_str().unwrap_or_default().into(),
            ],
            focused: 0,
            editing: false,
            auth_required: row["auth_required"].as_bool().unwrap_or(true),
        }
    }
    pub fn request(&self) -> Value {
        json!({"name":self.name,"model":self.fields[0],"provider":{"base_url":if self.fields[1].is_empty(){Value::Null}else{json!(self.fields[1])},"api_key":self.fields[2],"api_format":self.fields[3],"api_key_env":if self.fields[4].is_empty(){Value::Null}else{json!(self.fields[4])},"auth_required":self.auth_required}})
    }
    pub fn clear_secret(&mut self) {
        self.fields[2].clear();
    }
}
