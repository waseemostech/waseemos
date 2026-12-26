use crate::{
    app::{App, Focus},
    theme::*,
};
use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let form = &app.gateway_form;
    let mut labels = vec![
        "WORKSPACE",
        "GATEWAY PORT",
        "BIND / loopback or actual IP",
        "AUTH MODE / none, token, password",
        "TOKEN OR PASSWORD / blank keeps saved value",
    ];
    labels.extend(crate::agent_settings::LABELS);
    let mut lines = vec![
        Line::from(Span::styled(
            "SERVICE CONFIGURATION",
            Style::default().fg(ACCENT),
        )),
        Line::from(format!("Config: {}", app.config_path.display())),
        Line::from(""),
    ];
    let mut focus_row = 0;
    for (index, label) in labels.iter().enumerate() {
        if form.focused == index {
            focus_row = Paragraph::new(lines.clone())
                .wrap(Wrap { trim: false })
                .line_count(area.width.saturating_sub(2));
        }
        lines.push(Line::from(Span::styled(
            format!(
                "{} {label}",
                if form.editing && index == form.focused {
                    "›"
                } else {
                    " "
                }
            ),
            Style::default().fg(if form.editing && index == form.focused {
                ACCENT
            } else {
                SECONDARY
            }),
        )));
        let display = Line::from(format!(
            "   {}",
            if index == 4 {
                if form.fields[4].is_empty() {
                    "••••  saved credential remains private".into()
                } else {
                    "•".repeat(form.fields[4].chars().count().min(32))
                }
            } else {
                form.fields[index].clone()
            }
        ));
        lines.push(
            if app.focus == Focus::Content && form.editing && form.focused == index {
                crate::widgets::field_value(&form.fields[index], &app.field_cursor, index == 4)
            } else {
                display
            },
        );
        lines.push(Line::from(""));
    }
    lines.push(Line::from(if form.editing {
        "↑ ↓ / Tab field · ← → cursor · Enter saves · Esc cancels"
    } else {
        "Enter or Edit below opens setup. Service buttons control gateway and web."
    }));
    lines.push(Line::from("Owned gateway restarts after network settings change. External gateways must be stopped first."));
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((
                if form.editing {
                    focus_row
                        .saturating_add(3)
                        .saturating_sub(usize::from(area.height.saturating_sub(2)))
                        as u16
                } else {
                    0
                },
                0,
            ))
            .block(focused_panel(
                "SETTINGS / ATOMIC CONFIGURATION",
                app.focus == Focus::Content,
            ))
            .wrap(Wrap { trim: false }),
        area,
    );
}
