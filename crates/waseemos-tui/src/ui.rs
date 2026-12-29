//! Responsive terminal shell; feature pages own their rendering.
use crate::{
    app::{App, Focus, View},
    controls, pages, shell,
    theme::*,
};
use ratatui::{
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};
pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(BACKGROUND).fg(TEXT)),
        area,
    );
    if area.width < 70 || area.height < 22 {
        frame.render_widget(Paragraph::new("WASEEMOS RUST\n\nResize this terminal to at least 70 × 22 cells.\nF12 / Ctrl+C exits safely.").style(Style::default().fg(ACCENT)),area);
        return;
    }
    let rows = shell::layout(area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " ◇ WASEEMOS ",
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("RUST", Style::default().fg(WARM)),
            Span::styled(
                format!("   v{}", env!("CARGO_PKG_VERSION")),
                Style::default().fg(SECONDARY),
            ),
            Span::styled(
                if app.online {
                    "    ● GATEWAY ONLINE"
                } else {
                    "    ○ GATEWAY OFFLINE"
                },
                Style::default().fg(if app.online { SUCCESS } else { SECONDARY }),
            ),
        ]))
        .block(panel("LOCAL-FIRST AI WORKSPACE")),
        rows.header,
    );
    for (index, rect) in shell::buttons(rows.pages, View::ALL.len())
        .iter()
        .enumerate()
    {
        let active = View::ALL[index] == app.view;
        let label = if area.width < 110 {
            [
                "Home", "Chat", "Adapters", "AI", "Jobs", "Files", "Activity",
            ][index]
        } else {
            View::ALL[index].label()
        };
        let mut style = Style::default()
            .fg(if active { BACKGROUND } else { SECONDARY })
            .bg(if active { ACCENT } else { PANEL });
        if active && app.focus == Focus::Pages {
            style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        }
        frame.render_widget(
            Paragraph::new(format!("F{} {}", index + 1, label))
                .alignment(Alignment::Center)
                .style(style),
            *rect,
        );
    }
    match app.view {
        View::Overview => pages::dashboard::render(frame, rows.content, app),
        View::Chat => pages::chat::render(frame, rows.content, app),
        View::Adapters => pages::adapters::render(frame, rows.content, app),
        View::Providers => pages::providers::render(frame, rows.content, app),
        View::Automation => pages::automation::render(frame, rows.content, app),
        View::Files => pages::files::render(frame, rows.content, app),
        View::Settings => pages::settings::render(frame, rows.content, app),
        View::Logs => pages::logs::render(frame, rows.content, app),
    }
    frame.render_widget(
        Paragraph::new(app.notice.as_str()).style(Style::default().fg(
            if app.notice.starts_with("Error:") {
                ERROR
            } else {
                ACCENT
            },
        )),
        rows.notice,
    );
    render_buttons(frame, rows.context, app, &controls::context(app), 0);
    render_buttons(frame, rows.global, app, &controls::GLOBAL, 1);
    let help = match app.focus {
        Focus::Pages => "← → Pages  Enter / ↓ Select  ↑ Service buttons  Tab Focus  Click buttons",
        Focus::Actions => "← → Button  ↑ ↓ Row  Enter / Space Activate  Tab Focus  Esc Pages",
        Focus::Content if app.editing() => {
            "↑ ↓ / Tab Field  ← → Cursor  Enter Save  Esc Cancel  Click buttons"
        }
        Focus::Content if app.view == View::Chat => {
            "← → ↑ ↓ Cursor  Enter Send  Tab Buttons  Esc Pages  Ctrl+X Cancel"
        }
        Focus::Content => "↑ ↓ Select / scroll  Enter Open  Tab Buttons  Esc Pages  Click buttons",
    };
    frame.render_widget(
        Paragraph::new(help).style(Style::default().fg(SECONDARY)),
        rows.help,
    );
}

fn render_buttons(
    frame: &mut Frame,
    row: Rect,
    app: &App,
    controls: &[controls::Control],
    index: usize,
) {
    for (i, rect) in shell::buttons(row, controls.len()).iter().enumerate() {
        let control = controls[i];
        let selected = app.focus == Focus::Actions
            && app.action_row == index
            && app.selected_control.min(controls.len().saturating_sub(1)) == i;
        let mut style = if selected {
            Style::default()
                .fg(BACKGROUND)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT).bg(PANEL)
        };
        if !control.enabled(app) {
            style = style.add_modifier(Modifier::DIM);
        }
        frame.render_widget(
            Paragraph::new(format!("[ {} ]", control.label(app)))
                .alignment(Alignment::Center)
                .style(style),
            *rect,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};
    use std::path::PathBuf;
    use waseemos_config::WaseemosConfig;

    fn screen(app: &App, width: u16, height: u16) -> (String, ratatui::buffer::Buffer) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| render(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text = buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        (text, buffer)
    }

    #[test]
    fn console_sizes_keep_navigation_and_controls_visible_with_colored_selection() {
        let mut app = App::new(
            WaseemosConfig::default(),
            PathBuf::from("configuration.json"),
        );
        for (width, height) in [(70, 22), (80, 24), (120, 40)] {
            for view in View::ALL {
                app.view = view;
                let (text, buffer) = screen(&app, width, height);
                assert!(
                    text.contains("F7"),
                    "navigation clipped at {width}x{height}"
                );
                assert!(
                    text.contains("F12 Quit"),
                    "quit control clipped at {width}x{height}"
                );
                assert!(text.contains("F8 Start"));
                assert!(
                    buffer
                        .content
                        .iter()
                        .any(|cell| cell.bg == ACCENT && cell.fg == BACKGROUND),
                    "selected navigation lacks a readable color highlight"
                );
                assert_ne!(ACCENT, TEXT);
                for cell in &buffer.content {
                    assert!([
                        BACKGROUND,
                        PANEL,
                        BORDER,
                        ACCENT,
                        TEXT,
                        SECONDARY,
                        SUCCESS,
                        ERROR,
                        WARM,
                        ratatui::style::Color::Reset
                    ]
                    .contains(&cell.fg));
                    assert!([BACKGROUND, PANEL, ACCENT, ratatui::style::Color::Reset]
                        .contains(&cell.bg));
                }
            }
        }
    }

    #[test]
    fn short_console_scrolls_setup_to_focused_field_and_never_renders_secrets() {
        let mut app = App::new(
            WaseemosConfig::default(),
            PathBuf::from("configuration.json"),
        );
        app.focus = Focus::Content;
        app.view = View::Providers;
        app.provider_form.editing = true;
        app.provider_form.fields[2] = "private-provider-secret-never-display".into();
        app.provider_form.focused = 5;
        let (text, _) = screen(&app, 80, 24);
        assert!(text.contains("AUTHENTICATION REQUIRED"));
        assert!(!text.contains("private-provider-secret"));
        app.view = View::Settings;
        app.gateway_form.editing = true;
        app.gateway_form.focused = 4;
        app.gateway_form.fields[4] = "private-gateway-secret-never-display".into();
        let (text, _) = screen(&app, 80, 24);
        assert!(text.contains("TOKEN OR PASSWORD"));
        assert!(!text.contains("private-gateway-secret"));
    }

    #[test]
    fn chat_page_up_moves_back_from_the_live_tail() {
        let mut app = App::new(WaseemosConfig::default(), PathBuf::from("test.json"));
        app.navigate(View::Chat);
        app.chat.push(crate::app::ChatLine {
            role: "assistant".into(),
            text: (0..40)
                .map(|i| format!("row{i:03}"))
                .collect::<Vec<_>>()
                .join("\n"),
        });
        let (tail, _) = screen(&app, 80, 24);
        assert!(tail.contains("row039"));
        app.handle_key(crossterm::event::KeyEvent::from(
            crossterm::event::KeyCode::PageUp,
        ));
        let (older, _) = screen(&app, 80, 24);
        assert!(older.contains("row031"));
        assert!(!older.contains("row039"));
        app.handle_key(crossterm::event::KeyEvent::from(
            crossterm::event::KeyCode::PageDown,
        ));
        let (tail, _) = screen(&app, 80, 24);
        assert!(tail.contains("row039"));
    }

    #[test]
    fn adapters_view_renders_empty_hint_and_connected_status() {
        let mut app = App::new(WaseemosConfig::default(), PathBuf::from("test.json"));
        app.navigate(View::Adapters);
        let (empty_text, _) = screen(&app, 80, 24);
        assert!(empty_text.contains("No live adapter data"));
        assert!(empty_text.contains("adapters.slots.list"));
        app.adapter_slots = vec![
            serde_json::json!({
                "id": "telegram",
                "title": "Telegram",
                "source": "channel",
                "implemented": true,
                "configured": true,
                "enabled": true,
                "connected": true,
                "available": true,
                "platform_supported": true,
                "reason": "ready"
            }),
            serde_json::json!({
                "id": "imessage",
                "title": "iMessage",
                "source": "channel",
                "implemented": false,
                "configured": true,
                "enabled": false,
                "connected": false,
                "available": false,
                "platform_supported": false,
                "reason": "unsupported_platform"
            }),
        ];
        let (loaded_text, buffer) = screen(&app, 100, 24);
        assert!(loaded_text.contains("CONNECTED"));
        assert!(loaded_text.contains("UNSUPPORTED"));
        assert!(loaded_text.contains("2 slots"));
        assert!(buffer.content.iter().any(|cell| cell.fg == SUCCESS));
    }
}
