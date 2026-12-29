//! Terminal application state, separate from rendering, input and side effects.
use crate::{
    events::Action,
    files::{FileView, ImageAttachment},
    providers::ProviderForm,
    settings::GatewayForm,
};
use serde_json::Value;
use std::{collections::VecDeque, path::PathBuf};
use waseemos_config::WaseemosConfig;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Overview,
    Chat,
    Adapters,
    Providers,
    Automation,
    Files,
    Settings,
    Logs,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Pages,
    Content,
    Actions,
}
impl View {
    pub const ALL: [Self; 7] = [
        Self::Overview,
        Self::Chat,
        Self::Adapters,
        Self::Providers,
        Self::Automation,
        Self::Files,
        Self::Logs,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "OVERVIEW",
            Self::Chat => "CHAT",
            Self::Adapters => "ADAPTERS",
            Self::Providers => "PROVIDERS",
            Self::Automation => "AUTOMATION",
            Self::Files => "FILES",
            Self::Settings => "SETTINGS",
            Self::Logs => "ACTIVITY",
        }
    }
}
pub struct ChatLine {
    pub role: String,
    pub text: String,
}
pub struct App {
    pub config: WaseemosConfig,
    pub config_path: PathBuf,
    pub view: View,
    pub focus: Focus,
    pub action_row: usize,
    pub selected_control: usize,
    pub cancel_requested: bool,
    pub(crate) input_cursor: crate::editor::Cursor,
    pub(crate) field_cursor: crate::editor::Cursor,
    pub should_quit: bool,
    pub busy: bool,
    pub input: String,
    pub chat: Vec<ChatLine>,
    pub session: String,
    pub attachment: Option<ImageAttachment>,
    pub scroll: u16,
    pub follow: bool,
    pub online: bool,
    pub status: Option<Value>,
    pub latency: VecDeque<u64>,
    pub activity: VecDeque<String>,
    pub notice: String,
    pub catalog: Vec<Value>,
    pub adapter_slots: Vec<Value>,
    pub selected_provider: usize,
    pub provider_form: ProviderForm,
    pub gateway_form: GatewayForm,
    pub files: FileView,
    pub workspace_root: PathBuf,
    pub jobs: Vec<Value>,
    pub selected_job: usize,
    pub cron_form: Option<Vec<String>>,
    pub cron_focus: usize,
    /// Two-step confirmation target for destructive `d` job delete (`W-P1-23`).
    pub pending_delete: Option<String>,
    /// Optional stored-session picker loaded via `sessions.list` (`W-P1-23`).
    pub session_picker: Option<Vec<String>>,
    pub selected_session: usize,
    pub thinking: bool,
    pub codex_status: String,
    pub actions: Vec<Action>,
}
impl App {
    pub fn new(config: WaseemosConfig, config_path: PathBuf) -> Self {
        let gateway_form = GatewayForm::from_config(&config);
        let workspace_root = PathBuf::from(&config.agents.defaults.workspace);
        let files = FileView::empty(workspace_root.clone());
        let mut app = Self {
            config,
            config_path,
            view: View::Overview,
            focus: Focus::Pages,
            action_row: 0,
            selected_control: 0,
            cancel_requested: false,
            input_cursor: crate::editor::Cursor::default(),
            field_cursor: crate::editor::Cursor::default(),
            should_quit: false,
            busy: false,
            input: String::new(),
            chat: Vec::new(),
            session: format!("tui:{}", uuid_id()),
            attachment: None,
            scroll: 0,
            follow: true,
            online: false,
            status: None,
            latency: VecDeque::new(),
            activity: VecDeque::new(),
            notice:
                "Welcome. Use arrow keys to choose a page, then Enter. Buttons also accept clicks."
                    .into(),
            catalog: Vec::new(),
            adapter_slots: Vec::new(),
            selected_provider: 0,
            provider_form: ProviderForm::default(),
            gateway_form,
            files,
            workspace_root,
            jobs: Vec::new(),
            selected_job: 0,
            cron_form: None,
            cron_focus: 0,
            pending_delete: None,
            session_picker: None,
            selected_session: 0,
            thinking: false,
            codex_status: "Not checked".into(),
            actions: vec![Action::RefreshProviders, Action::CodexStatus],
        };
        app.log("WaseemOS Rust control terminal opened");
        app
    }
    pub fn log(&mut self, text: impl Into<String>) {
        let text = format!(
            "{}  {}",
            chrono::Local::now().format("%H:%M:%S"),
            text.into()
        );
        self.activity.push_back(text);
        while self.activity.len() > 500 {
            self.activity.pop_front();
        }
    }
    pub fn navigate(&mut self, view: View) {
        self.focus = Focus::Content;
        self.selected_control = 0;
        self.pending_delete = None;
        self.session_picker = None;
        if self.view == view {
            return;
        }
        self.view = view;
        match view {
            View::Adapters => self.actions.push(Action::RefreshAdapters),
            View::Providers => self.actions.push(Action::RefreshProviders),
            View::Automation => self.actions.push(Action::RefreshJobs),
            View::Files => self.actions.push(Action::Browse(self.files.path.clone())),
            _ => {}
        }
    }
    pub fn apply_catalog(&mut self, value: Value) {
        self.catalog = value["providers"].as_array().cloned().unwrap_or_default();
        self.selected_provider = self
            .selected_provider
            .min(self.catalog.len().saturating_sub(1));
        if !self.provider_form.editing {
            self.select_provider();
        }
    }
    pub fn apply_adapter_catalog(&mut self, value: Value) {
        self.adapter_slots = value["slots"].as_array().cloned().unwrap_or_default();
    }
    pub fn select_provider(&mut self) {
        if let Some(row) = self.catalog.get(self.selected_provider) {
            self.provider_form = ProviderForm::select(row, &self.config.agent.model);
        }
    }
    pub fn append_delta(&mut self, delta: &str) {
        if let Some(line) = self.chat.last_mut().filter(|line| line.role == "assistant") {
            line.text.push_str(delta);
        }
    }
    pub fn apply_loaded_session(&mut self, session_id: String, history: Value) {
        let mut lines = Vec::new();
        if let Some(rows) = history.as_array() {
            for row in rows {
                let role = row["role"].as_str().unwrap_or("");
                if !matches!(role, "user" | "assistant") {
                    continue;
                }
                let mut parts = Vec::new();
                if let Some(blocks) = row["content"].as_array() {
                    for block in blocks {
                        match block["type"].as_str() {
                            Some("text") => {
                                if let Some(text) = block["text"].as_str() {
                                    parts.push(text.to_owned());
                                }
                            }
                            Some("image") => parts.push("[image attachment]".to_owned()),
                            _ => {}
                        }
                    }
                }
                let text = parts.join("");
                if !text.is_empty() {
                    lines.push(ChatLine {
                        role: role.to_owned(),
                        text,
                    });
                }
            }
        }
        self.session = session_id;
        self.chat = lines;
        self.session_picker = None;
        self.scroll = 0;
        self.follow = true;
        self.log(format!("Resumed session {}", self.session));
    }
    pub fn new_session(&mut self) {
        if self.busy {
            return;
        }
        self.session = format!("tui:{}", uuid_id());
        self.chat.clear();
        self.session_picker = None;
        self.input.clear();
        self.input_cursor.end(&self.input);
        self.attachment = None;
        self.scroll = 0;
        self.follow = true;
        self.log("Started a fresh chat session");
    }
}
fn uuid_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}
