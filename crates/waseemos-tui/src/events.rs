use crate::{files::FileView, providers::ProviderForm, settings::GatewayForm};
use serde_json::Value;
pub enum Action {
    Send,
    StartGateway,
    StopGateway,
    ToggleWeb,
    OpenWeb,
    SaveProvider(ProviderForm),
    SaveGateway(GatewayForm),
    RefreshProviders,
    RefreshAdapters,
    RefreshJobs,
    RunJob(String),
    DeleteJob(String),
    CreateJob {
        name: String,
        schedule: String,
        prompt: String,
    },
    Browse(std::path::PathBuf),
    OpenFile(std::path::PathBuf),
    Attach(std::path::PathBuf),
    ListSessions,
    LoadSession(String),
    CodexLogin,
    CodexStatus,
}
pub enum UiEvent {
    Delta(String),
    Thinking,
    Finished(Result<(), String>),
    Status {
        result: Result<Value, String>,
        latency_ms: u64,
    },
    Catalog(Value),
    Adapters(Value),
    Jobs(Value),
    Sessions(Vec<String>),
    SessionLoaded {
        session_id: String,
        history: Value,
    },
    Config(Box<waseemos_config::WaseemosConfig>),
    Files {
        view: FileView,
        root: std::path::PathBuf,
    },
    Attachment(crate::files::ImageAttachment),
    Notice(Result<String, String>),
    Codex(String),
}
