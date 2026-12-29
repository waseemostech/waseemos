use crate::{app::App, theme::*};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph, Wrap},
    Frame,
};
use serde_json::Value;

fn state(row: &Value) -> (&'static str, ratatui::style::Color) {
    if row["platform_supported"] == false {
        ("UNSUPPORTED", SECONDARY)
    } else if row["implemented"] != true {
        ("NOT IMPLEMENTED", SECONDARY)
    } else if row["connected"] == true {
        ("CONNECTED", SUCCESS)
    } else if row["source"] == "agent_tool" || row["source"] == "gateway_transport" {
        if row["enabled"] == false {
            ("UNAVAILABLE", WARM)
        } else {
            ("AVAILABLE", ACCENT)
        }
    } else if row["enabled"] == false {
        ("DISABLED", WARM)
    } else if row["configured"] == false {
        ("NEEDS CONFIG", WARM)
    } else if row["available"] == true {
        ("DISCONNECTED", WARM)
    } else {
        ("STOPPED", SECONDARY)
    }
}

fn item(row: &Value, width: u16) -> ListItem<'static> {
    let (label, color) = state(row);
    let name = row["title"].as_str().unwrap_or("Unknown adapter");
    let reason = row["reason"].as_str().unwrap_or("status unavailable");
    let line = if width >= 42 {
        Line::from(vec![
            Span::styled(format!("{label:<15}"), Style::default().fg(color)),
            Span::styled(format!("{name:<14}"), Style::default().fg(TEXT)),
            Span::styled(reason.replace('_', " "), Style::default().fg(SECONDARY)),
        ])
    } else {
        Line::from(vec![
            Span::styled(format!("{label:<14}"), Style::default().fg(color)),
            Span::styled(name.to_owned(), Style::default().fg(TEXT)),
        ])
    };
    ListItem::new(line)
}

pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let rows = if app.adapter_slots.is_empty() {
        Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(area)
    } else {
        Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).split(area)
    };
    let implemented = app
        .adapter_slots
        .iter()
        .filter(|row| row["implemented"] == true)
        .count();
    let connected = app
        .adapter_slots
        .iter()
        .filter(|row| row["connected"] == true)
        .count();
    let configured = app
        .adapter_slots
        .iter()
        .filter(|row| row["configured"] == true)
        .count();
    let summary = if app.adapter_slots.is_empty() {
        "No live adapter data. Connect to the gateway, then choose Refresh.".to_owned()
    } else {
        format!(
            "{} slots   ·   {} implemented   ·   {} configured   ·   {} connected",
            app.adapter_slots.len(),
            implemented,
            configured,
            connected
        )
    };
    frame.render_widget(
        Paragraph::new(summary)
            .style(Style::default().fg(ACCENT))
            .block(panel("GATEWAY ADAPTER STATUS")),
        rows[0],
    );
    let columns =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[1]);
    let split = app.adapter_slots.len().div_ceil(2);
    for (column, rect) in columns.iter().enumerate() {
        let start = column * split;
        let end = (start + split).min(app.adapter_slots.len());
        let items = app.adapter_slots[start..end]
            .iter()
            .map(|row| item(row, rect.width.saturating_sub(2)))
            .collect::<Vec<_>>();
        frame.render_widget(
            List::new(items)
                .block(panel(if column == 0 {
                    "ADAPTERS / 1"
                } else {
                    "ADAPTERS / 2"
                }))
                .highlight_style(Style::default().fg(TEXT)),
            *rect,
        );
    }
    if app.adapter_slots.is_empty() {
        frame.render_widget(
            Paragraph::new("Press Enter or choose Refresh to request adapters.slots.list from the authenticated gateway.")
                .style(Style::default().fg(SECONDARY))
                .wrap(Wrap { trim: true }),
            rows[2],
        );
    }
}
