use crate::{app::App, brand::WORDMARK, theme::*};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::{Paragraph, Sparkline, Wrap},
    Frame,
};

pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let rows = Layout::vertical([Constraint::Length(8), Constraint::Min(7)]).split(area);
    let mut wordmark: Vec<Line> = WORDMARK
        .lines()
        .map(|line| Line::styled(line, Style::default().fg(ACCENT)))
        .collect();
    wordmark.push(Line::styled(
        format!(
            "   R U S T  /  v{}  /  LOCAL CONTROL SURFACE",
            env!("CARGO_PKG_VERSION")
        ),
        Style::default().fg(WARM),
    ));
    frame.render_widget(
        Paragraph::new(wordmark)
            .style(Style::default().fg(TEXT).add_modifier(Modifier::BOLD))
            .block(panel("WASEEMOS / OPERATOR DECK")),
        rows[0],
    );
    let columns =
        Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).split(rows[1]);
    let left = Layout::vertical([Constraint::Length(7), Constraint::Min(0)]).split(columns[0]);
    let details = vec![
        Line::from(format!("MODEL     {}", app.config.agent.model)),
        Line::from(format!(
            "WORKSPACE {}",
            app.config.agents.defaults.workspace
        )),
        Line::from(format!(
            "GATEWAY   {}:{}",
            app.config.gateway.bind, app.config.gateway.port
        )),
        Line::from(format!(
            "PLATFORM  {} / {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )),
        Line::from(format!("CODEX     {}", app.codex_status)),
    ];
    // Keep labels and controls visible at the standard 80 × 24 console size.
    // Full paths remain available on Files and Settings rather than pushing status off-screen.
    frame.render_widget(
        Paragraph::new(details).block(panel("LOCAL RUNTIME")),
        left[0],
    );
    if left[1].height >= 4 {
        let activity: Vec<Line> = app
            .activity
            .iter()
            .rev()
            .take(usize::from(left[1].height.saturating_sub(2)))
            .map(|line| Line::from(line.as_str()))
            .collect();
        frame.render_widget(
            Paragraph::new(activity)
                .block(panel("ACTIVITY"))
                .wrap(Wrap { trim: false }),
            left[1],
        );
    }
    let right = Layout::vertical([Constraint::Length(8), Constraint::Min(0)]).split(columns[1]);
    let status = app.status.as_ref();
    let value = |key: &str| {
        status
            .and_then(|s| s[key].as_u64())
            .map_or_else(|| "—".into(), |number| number.to_string())
    };
    let web = if !app.online {
        "not connected"
    } else if status.is_some_and(|s| s["web_ui"] == true) {
        "enabled"
    } else {
        "disabled"
    };
    let mut metrics = vec![
        Line::from(if app.online {
            "● GATEWAY ONLINE"
        } else {
            "○ GATEWAY OFFLINE"
        }),
        Line::from(format!("Uptime        {} s", value("uptime_secs"))),
        Line::from(format!("Web UI        {web}")),
        Line::from(format!("Sessions      {}", value("sessions"))),
        Line::from(format!("Messages      {}", value("messages"))),
        Line::from(format!("API tokens    {}", value("reported_tokens"))),
    ];
    if right[0].height < 8 {
        metrics.remove(0); // The persistent header already reports online/offline.
    }
    frame.render_widget(
        Paragraph::new(metrics).block(panel("SERVICE / LIVE")),
        right[0],
    );
    if right[1].height >= 4 {
        let samples: Vec<u64> = app.latency.iter().copied().collect();
        frame.render_widget(
            Sparkline::default()
                .block(panel("RPC LATENCY / MEASURED ms"))
                .data(&samples)
                .style(Style::default().fg(TEXT)),
            right[1],
        );
    }
}
