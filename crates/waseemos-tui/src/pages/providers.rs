use crate::{
    app::{App, Focus},
    theme::*,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let cols =
        Layout::horizontal([Constraint::Percentage(28), Constraint::Percentage(72)]).split(area);
    let rows: Vec<ListItem> = app
        .catalog
        .iter()
        .map(|row| {
            ListItem::new(format!(
                "{} {}",
                if row["selected"] == true {
                    "●"
                } else {
                    "○"
                },
                row["name"].as_str().unwrap_or("?")
            ))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(app.selected_provider));
    frame.render_stateful_widget(
        List::new(rows)
            .block(focused_panel(
                "PROVIDERS",
                app.focus == Focus::Content && !app.provider_form.editing,
            ))
            .highlight_style(Style::default().fg(BACKGROUND).bg(ACCENT))
            .highlight_symbol("› "),
        cols[0],
        &mut state,
    );
    let form = &app.provider_form;
    let labels = [
        "MODEL / provider/model",
        "BASE URL",
        "API KEY / blank keeps saved key",
        "WIRE PROTOCOL",
        "KEY ENVIRONMENT",
        "AUTHENTICATION REQUIRED",
    ];
    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "{}  /  {}",
                form.name.to_uppercase(),
                if form.editing {
                    "EDITING"
                } else {
                    "CONFIGURATION"
                }
            ),
            Style::default().fg(ACCENT),
        )),
        Line::from(""),
    ];
    let mut focus_row = 0;
    for (index, label) in labels.iter().enumerate() {
        if form.focused == index {
            focus_row = Paragraph::new(lines.clone())
                .wrap(Wrap { trim: false })
                .line_count(cols[1].width.saturating_sub(2));
        }
        let value = if index == 5 {
            if form.auth_required {
                "[x] yes".into()
            } else {
                "[ ] no · local service".into()
            }
        } else if index == 2 {
            if form.fields[2].is_empty() {
                "••••  existing key is never displayed".into()
            } else {
                "•".repeat(form.fields[2].chars().count().min(32))
            }
        } else {
            form.fields[index].clone()
        };
        lines.push(Line::from(Span::styled(
            format!(
                "{} {label}",
                if form.editing && form.focused == index {
                    "›"
                } else {
                    " "
                }
            ),
            Style::default().fg(if form.editing && form.focused == index {
                ACCENT
            } else {
                SECONDARY
            }),
        )));
        lines.push(
            if app.focus == Focus::Content && form.editing && form.focused == index && index < 5 {
                crate::widgets::field_value(&form.fields[index], &app.field_cursor, index == 2)
            } else {
                Line::from(format!("   {value}"))
            },
        );
        lines.push(Line::from(""));
    }
    lines.push(Line::from(Span::styled(
        if form.editing {
            "↑ ↓ / Tab field · ← → cursor · Space toggles auth · Save / Cancel below"
        } else {
            "↑ ↓ choose provider · Enter edit · n custom endpoint"
        },
        Style::default().fg(ACCENT),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(format!("Codex status: {}", app.codex_status)));
    lines.push(Line::from(
        "F11 opens official Codex browser login; codex/<model> runs the signed-in CLI.",
    ));
    lines.push(Line::from(
        "Qwen: local Ollama or ModelStudio-compatible API. Gemini: API key.",
    ));
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((
                if form.editing {
                    focus_row
                        .saturating_add(3)
                        .saturating_sub(usize::from(cols[1].height.saturating_sub(2)))
                        as u16
                } else {
                    0
                },
                0,
            ))
            .block(focused_panel(
                "PROVIDER SETUP / PRIVATE LOCAL STORAGE",
                app.focus == Focus::Content && form.editing,
            ))
            .wrap(Wrap { trim: false }),
        cols[1],
    );
}
