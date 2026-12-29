//! Real, shared commands for keyboard-selected and mouse-clicked terminal buttons.
use crate::{
    app::{App, Focus, View},
    events::Action,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Gateway,
    Web,
    Browser,
    Login,
    Quit,
    Chat,
    Adapters,
    Providers,
    Files,
    Settings,
    New,
    Resume,
    Primary,
    Cancel,
    Reload,
    Delete,
    Parent,
    Attach,
    Latest,
}
pub const GLOBAL: [Control; 5] = [
    Control::Gateway,
    Control::Web,
    Control::Browser,
    Control::Login,
    Control::Quit,
];
pub fn context(app: &App) -> Vec<Control> {
    use Control::*;
    match app.view {
        View::Overview => vec![Chat, Adapters, Providers, Files, Settings],
        View::Chat => vec![New, Resume, if app.busy { Cancel } else { Primary }],
        View::Adapters => vec![Reload],
        View::Providers | View::Settings if app.editing() => vec![Primary, Cancel],
        View::Providers => vec![Primary, New, Reload],
        View::Settings => vec![Primary],
        View::Automation if app.editing() => vec![Primary, Cancel],
        View::Automation => vec![New, Primary, Delete, Reload],
        View::Files => vec![Primary, Parent, Attach],
        View::Logs => vec![Latest],
    }
}
impl Control {
    pub fn label(self, app: &App) -> &'static str {
        use Control::*;
        match self {
            Gateway => {
                if app.online {
                    "F8 Stop"
                } else {
                    "F8 Start"
                }
            }
            Web => {
                if app.config.gateway.web_ui {
                    "F9 Web off"
                } else {
                    "F9 Web on"
                }
            }
            Browser => "F10 Open",
            Login => "F11 Login",
            Quit => "F12 Quit",
            Chat => "Chat",
            Adapters => "Adapters",
            Providers => "AI providers",
            Files => "Files",
            Settings => "Gateway settings",
            New => match app.view {
                View::Chat => "New chat",
                View::Providers => "Custom API",
                _ => "New job",
            },
            Resume => "Resume",
            Primary => {
                if app.editing() {
                    if app.view == View::Automation {
                        "Create job"
                    } else {
                        "Save"
                    }
                } else {
                    match app.view {
                        View::Chat => "Send",
                        View::Automation => "Run job",
                        View::Files => "Open",
                        _ => "Edit",
                    }
                }
            }
            Cancel => "Cancel",
            Reload => "Refresh",
            Delete => "Delete job",
            Parent => "Up folder",
            Attach => "Attach image",
            Latest => "Latest logs",
        }
    }
    pub fn enabled(self, app: &App) -> bool {
        use Control::*;
        match self {
            Primary if app.view == View::Chat => {
                app.online && !app.busy && !app.input.trim().is_empty()
            }
            Primary | Delete if app.view == View::Automation && !app.editing() => {
                app.online && !app.jobs.is_empty()
            }
            Reload if app.view == View::Automation => app.online,
            Reload if app.view == View::Adapters => app.online,
            Primary if app.view == View::Files => !app.files.entries.is_empty(),
            Parent => app.files.path.parent().is_some() && app.files.path != app.workspace_root,
            Attach => app
                .files
                .entries
                .get(app.files.selected)
                .is_some_and(|entry| {
                    !entry.directory
                        && entry
                            .path
                            .extension()
                            .and_then(image::ImageFormat::from_extension)
                            .is_some()
                }),
            New if app.view == View::Chat => !app.busy,
            Resume if app.view == View::Chat => app.online && !app.busy,
            Browser => app.online && app.config.gateway.web_ui,
            _ => true,
        }
    }
}
impl App {
    pub fn editing(&self) -> bool {
        match self.view {
            View::Providers => self.provider_form.editing,
            View::Settings => self.gateway_form.editing,
            View::Automation => self.cron_form.is_some(),
            _ => false,
        }
    }
    pub fn activate(&mut self, control: Control) {
        if !control.enabled(self) {
            return;
        }
        use Control::*;
        match control {
            Gateway => self.actions.push(if self.online {
                Action::StopGateway
            } else {
                Action::StartGateway
            }),
            Web => self.actions.push(Action::ToggleWeb),
            Browser => self.actions.push(Action::OpenWeb),
            Login => self.actions.push(Action::CodexLogin),
            Quit => self.should_quit = true,
            Chat => self.navigate(View::Chat),
            Adapters => self.navigate(View::Adapters),
            Providers => self.navigate(View::Providers),
            Files => self.navigate(View::Files),
            Settings => self.navigate(View::Settings),
            New if self.view == View::Chat => {
                self.new_session();
                self.focus = Focus::Content;
            }
            Resume => {
                self.actions.push(Action::ListSessions);
                self.focus = Focus::Content;
            }
            Cancel if self.busy && self.view == View::Chat => self.cancel_requested = true,
            Latest => {
                self.scroll = 0;
                self.follow = true;
            }
            Reload => self.actions.push(match self.view {
                View::Providers => Action::RefreshProviders,
                View::Adapters => Action::RefreshAdapters,
                _ => Action::RefreshJobs,
            }),
            Primary => self.page_command(KeyCode::Enter),
            Cancel => self.page_command(KeyCode::Esc),
            New => self.page_command(KeyCode::Char('n')),
            Delete => self.page_command(KeyCode::Char('d')),
            Parent => self.page_command(KeyCode::Backspace),
            Attach => self.page_command(KeyCode::Char('a')),
        }
    }
    fn page_command(&mut self, code: KeyCode) {
        self.focus = Focus::Content;
        self.handle_page_key(KeyEvent::new(code, KeyModifiers::NONE));
    }
}
