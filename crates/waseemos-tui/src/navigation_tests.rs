//! Input regressions validate actual state transitions and dispatched actions.
use crate::{
    app::{App, Focus, View},
    controls::Control,
    events::Action,
    shell,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use serde_json::json;
use std::path::PathBuf;
fn app() -> App {
    let mut app = App::new(
        waseemos_config::WaseemosConfig::default(),
        PathBuf::from("test.json"),
    );
    app.actions.clear();
    app
}
fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}
fn click(app: &mut App, rect: Rect, area: Rect) {
    app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + rect.width / 2,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        },
        area,
    );
}
#[test]
fn arrow_navigation_enters_content_and_editing_never_changes_pages() {
    let mut app = app();
    press(&mut app, KeyCode::Right);
    assert_eq!((app.view, app.focus), (View::Chat, Focus::Pages));
    press(&mut app, KeyCode::Down);
    app.paste("helo");
    press(&mut app, KeyCode::Left);
    press(&mut app, KeyCode::Left);
    press(&mut app, KeyCode::Char('l'));
    assert_eq!(app.input, "hello");
    assert_eq!((app.view, app.focus), (View::Chat, Focus::Content));
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.focus, Focus::Pages);
    assert_eq!(app.input, "hello", "Esc to pages must preserve the draft");
    press(&mut app, KeyCode::Left);
    assert_eq!(app.view, View::Overview);
    press(&mut app, KeyCode::Left);
    assert_eq!(app.view, View::Logs, "page arrows wrap");
}
#[test]
fn service_buttons_dispatch_real_actions_without_function_keys() {
    let mut app = app();
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.actions.pop(), Some(Action::StartGateway)));
    app.online = true;
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.actions.pop(), Some(Action::StopGateway)));
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Char(' '));
    assert!(matches!(app.actions.pop(), Some(Action::ToggleWeb)));
    press(&mut app, KeyCode::Up);
    assert_eq!(app.action_row, 0);
    press(&mut app, KeyCode::Up);
    assert_eq!(app.focus, Focus::Content);
    press(&mut app, KeyCode::Tab);
    assert_eq!((app.focus, app.action_row), (Focus::Actions, 0));
    press(&mut app, KeyCode::BackTab);
    assert_eq!(app.focus, Focus::Content);
}
#[test]
fn forms_support_arrows_cursor_buttons_and_protect_drafts_during_refresh() {
    let mut app = app();
    app.navigate(View::Providers);
    app.apply_catalog(json!({"providers":[{"name":"local-a","base_url":"http://local-a"},{"name":"local-b","base_url":"http://local-b"}]}));
    press(&mut app, KeyCode::Down);
    assert_eq!(app.selected_provider, 1);
    press(&mut app, KeyCode::Enter);
    assert!(app.provider_form.editing);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Left);
    press(&mut app, KeyCode::Char('X'));
    assert_eq!(app.provider_form.fields[1], "http://local-Xb");
    app.apply_catalog(json!({"providers":[{"name":"local-a"},{"name":"local-b"}]}));
    assert_eq!(app.provider_form.fields[1], "http://local-Xb");
    for _ in 0..4 {
        press(&mut app, KeyCode::Down);
    }
    assert_eq!(app.provider_form.focused, 5);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.focus, Focus::Actions);
    press(&mut app, KeyCode::Right);
    app.provider_form.fields[2] = "never-log-this-secret".into();
    press(&mut app, KeyCode::Enter);
    assert!(!app.provider_form.editing);
    assert!(app.provider_form.fields[2].is_empty());
    assert!(!app
        .actions
        .iter()
        .any(|action| matches!(action, Action::SaveProvider(_))));
}
#[test]
fn save_and_cancel_buttons_use_same_form_actions_as_keyboard() {
    let mut app = app();
    app.navigate(View::Settings);
    app.activate(Control::Primary);
    assert!(app.gateway_form.editing);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Home);
    press(&mut app, KeyCode::Delete);
    app.activate(Control::Primary);
    let Some(Action::SaveGateway(form)) = app.actions.pop() else {
        panic!("save was not dispatched")
    };
    assert_eq!(form.fields[1], "8789");
    assert!(!app.gateway_form.editing);
    app.navigate(View::Automation);
    app.activate(Control::New);
    app.paste("Nightly");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    app.paste("Review the workspace");
    app.activate(Control::Primary);
    assert!(
        matches!(app.actions.pop(), Some(Action::CreateJob {name, prompt, ..}) if name == "Nightly" && prompt == "Review the workspace")
    );
}
#[test]
fn mouse_uses_the_visible_page_and_button_bounds_at_each_console_size() {
    for (width, height) in [(70, 22), (80, 24), (120, 40)] {
        let mut app = app();
        let area = Rect::new(0, 0, width, height);
        let layout = shell::layout(area);
        for (index, rect) in shell::buttons(layout.pages, 7).into_iter().enumerate() {
            click(&mut app, rect, area);
            assert_eq!(app.view, View::ALL[index]);
        }
        app.actions.clear();
        click(&mut app, shell::buttons(layout.global, 5)[0], area);
        assert!(matches!(app.actions.pop(), Some(Action::StartGateway)));
        app.navigate(View::Providers);
        app.apply_catalog(json!({"providers":[{"name":"a"},{"name":"b"},{"name":"c"}]}));
        click(
            &mut app,
            Rect::new(layout.content.x + 2, layout.content.y + 3, 1, 1),
            area,
        );
        assert_eq!(app.selected_provider, 2);
        assert_eq!(app.focus, Focus::Content);
    }
}
#[test]
fn disabled_send_never_dispatches_and_cancel_uses_the_active_stream_flag() {
    let mut app = app();
    app.navigate(View::Chat);
    app.paste("Hello");
    app.activate(Control::Primary);
    assert!(app.actions.is_empty());
    app.online = true;
    app.activate(Control::Primary);
    assert!(matches!(app.actions.pop(), Some(Action::Send)));
    app.busy = true;
    app.activate(Control::Cancel);
    assert!(app.cancel_requested);
    app.cancel_requested = false;
    app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
    assert!(app.cancel_requested);
}

#[test]
fn parent_control_respects_the_actual_canonical_workspace_root() {
    let mut app = app();
    let configured = std::env::temp_dir();
    let canonical = configured.canonicalize().unwrap();
    app.config.agents.defaults.workspace = configured.to_string_lossy().into_owned();
    app.navigate(View::Files);
    app.actions.clear();
    app.workspace_root = canonical.clone();
    app.files.path = canonical.clone();
    assert!(!Control::Parent.enabled(&app));
    press(&mut app, KeyCode::Backspace);
    app.activate(Control::Parent);
    assert!(
        app.actions.is_empty(),
        "root navigation must not queue an invalid parent"
    );
    app.files.path.push("navigation-child");
    assert!(Control::Parent.enabled(&app));
    app.activate(Control::Parent);
    assert!(matches!(app.actions.pop(), Some(Action::Browse(parent)) if parent == canonical));
}

#[test]
fn agent_fields_are_editable_with_arrows_and_apply_real_config() {
    let mut app = app();
    app.navigate(View::Settings);
    app.activate(Control::Primary);
    for _ in 0..5 {
        press(&mut app, KeyCode::Down);
    }
    assert_eq!(app.gateway_form.focused, 5);
    app.gateway_form.fields[5] = "workspace".into();
    app.gateway_form.fields[6] = "high".into();
    app.gateway_form.fields[8] = "96".into();
    let applied = app.gateway_form.apply(app.config.clone()).unwrap();
    assert_eq!(
        applied.agent.access,
        waseemos_config::schema::AgentAccess::Workspace
    );
    assert_eq!(
        applied.agent.thinking,
        Some(waseemos_types::session::ThinkingLevel::High)
    );
    assert_eq!(applied.agent.max_rounds, 96);
    app.gateway_form.fields[8] = "0".into();
    assert!(app.gateway_form.apply(applied).is_err());
}

#[test]
fn cron_delete_requires_two_step_confirmation_and_cancels_on_move_or_esc() {
    let mut app = app();
    app.online = true;
    app.jobs = vec![
        json!({"id": "job-1", "name": "Daily digest"}),
        json!({"id": "job-2", "name": "Weekly check"}),
    ];
    app.navigate(View::Automation);
    app.actions.clear();

    // First 'd' arms confirmation without dispatching DeleteJob.
    press(&mut app, KeyCode::Char('d'));
    assert!(app.actions.is_empty());
    assert_eq!(app.pending_delete.as_deref(), Some("job-1"));
    assert!(app.notice.contains("Daily digest"));

    // Moving selection cancels confirmation.
    press(&mut app, KeyCode::Down);
    assert!(app.pending_delete.is_none());
    press(&mut app, KeyCode::Char('d'));
    assert!(app.actions.is_empty());
    assert_eq!(app.pending_delete.as_deref(), Some("job-2"));

    // Esc cancels confirmation.
    press(&mut app, KeyCode::Esc);
    assert!(app.pending_delete.is_none());

    // Two consecutive 'd' presses on the same row dispatch DeleteJob once.
    press(&mut app, KeyCode::Char('d'));
    assert!(app.actions.is_empty());
    press(&mut app, KeyCode::Char('d'));
    assert!(matches!(app.actions.pop(), Some(Action::DeleteJob(id)) if id == "job-2"));
    assert!(app.pending_delete.is_none());
}

#[test]
fn session_resume_loads_history_and_switches_active_session() {
    let mut app = app();
    app.online = true;
    app.navigate(View::Chat);
    app.actions.clear();
    app.activate(Control::Resume);
    assert!(matches!(app.actions.pop(), Some(Action::ListSessions)));

    app.session_picker = Some(vec!["main".into(), "tui:old-1".into()]);
    app.selected_session = 0;
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.actions.pop(), Some(Action::LoadSession(id)) if id == "tui:old-1"));

    app.apply_loaded_session(
        "tui:old-1".into(),
        json!([
            {"role": "user", "content": [{"type": "text", "text": "hello before"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "welcome back"}]}
        ]),
    );
    assert_eq!(app.session, "tui:old-1");
    assert!(app.session_picker.is_none());
    assert_eq!(app.chat.len(), 2);
    assert_eq!(app.chat[0].text, "hello before");
    assert_eq!(app.chat[1].text, "welcome back");
}
