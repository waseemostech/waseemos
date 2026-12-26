use crate::{
    app::{App, Focus},
    theme::*,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Paragraph, Wrap},
    Frame,
};
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    if let Some(sessions) = &app.session_picker {
        let items: Vec<ratatui::widgets::ListItem> = sessions
            .iter()
            .map(|id| ratatui::widgets::ListItem::new(id.as_str()))
            .collect();
        let mut state =
            ratatui::widgets::ListState::default().with_selected(Some(app.selected_session));
        frame.render_stateful_widget(
            ratatui::widgets::List::new(items)
                .block(focused_panel(
                    "RESUME SESSION / ↑ ↓ · Enter LOAD · Esc CANCEL",
                    true,
                ))
                .highlight_style(Style::default().fg(BACKGROUND).bg(ACCENT)),
            area,
            &mut state,
        );
        return;
    }
    let rows = Layout::vertical([
        Constraint::Min(5),
        Constraint::Length(if app.attachment.is_some() { 7 } else { 5 }),
    ])
    .split(area);
    let mut lines = Vec::new();
    for message in &app.chat {
        lines.push(Line::from(Span::styled(
            format!(
                "  {}",
                if message.role == "user" {
                    "YOU"
                } else if message.role == "error" {
                    "ERROR"
                } else {
                    "WASEEMOS"
                }
            ),
            Style::default()
                .fg(if message.role == "error" {
                    ERROR
                } else {
                    ACCENT
                })
                .add_modifier(Modifier::BOLD),
        )));
        for line in message.text.lines() {
            lines.push(Line::from(format!("  {line}")));
        }
        lines.push(Line::from(""));
    }
    if lines.is_empty() {
        lines = vec![
            Line::from(""),
            Line::from("  Start a conversation with your configured model."),
            Line::from("  Start launches the gateway. AI opens provider setup."),
            Line::from(""),
            Line::from(Span::styled(
                "  Attach images: Files → select image → Attach image",
                Style::default().fg(SECONDARY),
            )),
            Line::from("  New chat or Ctrl+N starts a fresh session."),
        ];
    }
    let p = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(panel(if app.thinking {
            "CHAT / THINKING…"
        } else if app.busy {
            "CHAT / STREAMING"
        } else {
            "CHAT / DURABLE SESSION"
        }));
    let height = p.line_count(rows[0].width.saturating_sub(2));
    let max = height
        .saturating_sub(usize::from(rows[0].height.saturating_sub(2)))
        .min(usize::from(u16::MAX)) as u16;
    let scroll = if app.follow {
        max
    } else {
        max.saturating_sub(app.scroll)
    };
    frame.render_widget(p.scroll((scroll, 0)), rows[0]);
    let focused = app.focus == Focus::Content;
    let block = focused_panel(
        if app.busy {
            "COMPOSER / RUNNING — Cancel below"
        } else {
            "COMPOSER"
        },
        focused,
    );
    let inside = block.inner(rows[1]);
    frame.render_widget(block, rows[1]);
    let cols = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(if app.attachment.is_some() { 16 } else { 0 }),
    ])
    .split(inside);
    let input_rows = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(if app.attachment.is_some() { 1 } else { 0 }),
        Constraint::Length(1),
    ])
    .split(cols[0]);
    let prefix = app.input_cursor.prefix(&app.input);
    let row = prefix
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        .min(usize::from(u16::MAX)) as u16;
    let column = Span::raw(prefix.rsplit('\n').next().unwrap_or_default())
        .width()
        .min(usize::from(u16::MAX)) as u16;
    let vertical = row.saturating_sub(input_rows[0].height.saturating_sub(1));
    let horizontal = column.saturating_sub(input_rows[0].width.saturating_sub(1));
    frame.render_widget(
        Paragraph::new(app.input.as_str()).scroll((vertical, horizontal)),
        input_rows[0],
    );
    frame.render_widget(
        Paragraph::new("Enter Send · Tab Buttons · Esc Pages")
            .style(Style::default().fg(SECONDARY)),
        input_rows[2],
    );
    if let Some(image) = &app.attachment {
        frame.render_widget(
            Paragraph::new(format!("[image] {}", image.name)).style(Style::default().fg(ACCENT)),
            input_rows[1],
        );
        crate::pages::files::render_image(frame, cols[1], &image.thumbnail);
    }
    if focused && !app.busy && input_rows[0].width > 0 && input_rows[0].height > 0 {
        frame.set_cursor_position((
            input_rows[0].x + column.saturating_sub(horizontal),
            input_rows[0].y + row.saturating_sub(vertical),
        ));
    }
}
