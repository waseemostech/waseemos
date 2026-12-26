use crate::{
    app::{App, Focus},
    theme::*,
};
use ratatui::{
    layout::Rect,
    text::Line,
    widgets::{Paragraph, Wrap},
    Frame,
};
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines: Vec<Line> = app
        .activity
        .iter()
        .map(|line| Line::from(line.as_str()))
        .collect();
    let visible = usize::from(area.height.saturating_sub(2));
    let start = lines
        .len()
        .saturating_sub(visible + usize::from(app.scroll));
    lines = lines.into_iter().skip(start).collect();
    frame.render_widget(
        Paragraph::new(lines)
            .block(focused_panel(
                "ACTIVITY / ACTUAL OPERATIONS",
                app.focus == Focus::Content,
            ))
            .wrap(Wrap { trim: false }),
        area,
    );
}
