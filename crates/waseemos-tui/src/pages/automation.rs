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
    if let Some(fields) = &app.cron_form {
        let mut lines = vec![Line::from("Create an actual persisted job"), Line::from("")];
        for (index, label) in [
            "NAME",
            "CRON / seconds minutes hours day month weekday",
            "PROMPT",
        ]
        .iter()
        .enumerate()
        {
            lines.push(Line::from(Span::styled(
                format!(
                    "{} {label}",
                    if index == app.cron_focus { "›" } else { " " }
                ),
                Style::default().fg(ACCENT),
            )));
            lines.push(if app.focus == Focus::Content && index == app.cron_focus {
                crate::widgets::field_value(&fields[index], &app.field_cursor, false)
            } else {
                Line::from(fields[index].as_str())
            });
            lines.push(Line::from(""));
        }
        lines.push(Line::from(
            "↑ ↓ / Tab field · ← → cursor · Create / Cancel below",
        ));
        frame.render_widget(
            Paragraph::new(lines)
                .block(focused_panel(
                    "AUTOMATION / NEW JOB",
                    app.focus == Focus::Content,
                ))
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    let cols =
        Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).split(area);
    let jobs: Vec<ListItem> = app
        .jobs
        .iter()
        .map(|job| {
            ListItem::new(format!(
                "{} {}",
                if job["enabled"] == true { "●" } else { "○" },
                job["name"].as_str().unwrap_or("job")
            ))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(app.selected_job));
    frame.render_stateful_widget(
        List::new(jobs)
            .block(focused_panel("PERSISTED JOBS", app.focus == Focus::Content))
            .highlight_style(Style::default().fg(BACKGROUND).bg(ACCENT)),
        cols[0],
        &mut state,
    );
    let text=app.jobs.get(app.selected_job).map(|job|serde_json::to_string_pretty(job).unwrap_or_default()).unwrap_or_else(||"No jobs loaded.\n\nn creates a scheduled agent job.\nr refreshes actual scheduler state.\nEnter queues the selected job now.\nd deletes the selected job (press d twice to confirm).".into());
    frame.render_widget(
        Paragraph::new(text)
            .block(panel(
                "JOB DETAILS / n NEW · Enter RUN · d DELETE (CONFIRM) · r REFRESH",
            ))
            .wrap(Wrap { trim: false }),
        cols[1],
    );
}
