use crate::{
    app::{App, Focus},
    theme::*,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Style},
    text::Line,
    widgets::{List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let cols =
        Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)]).split(area);
    let rows: Vec<ListItem> = app
        .files
        .entries
        .iter()
        .map(|e| {
            ListItem::new(format!(
                "{} {}{}",
                if e.directory { "▸" } else { "·" },
                e.name,
                if e.directory { "/" } else { "" }
            ))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(app.files.selected));
    frame.render_stateful_widget(
        List::new(rows)
            .block(focused_panel(
                "WORKSPACE FILES",
                app.focus == Focus::Content,
            ))
            .highlight_style(Style::default().fg(BACKGROUND).bg(ACCENT)),
        cols[0],
        &mut state,
    );
    let detail = Layout::vertical([Constraint::Min(4), Constraint::Length(4)]).split(cols[1]);
    if let Some(image) = &app.files.image {
        let block = panel("IMAGE / ACTUAL PIXELS");
        let inside = block.inner(detail[0]);
        frame.render_widget(block, detail[0]);
        render_image(frame, inside, image);
    } else {
        frame.render_widget(
            Paragraph::new(app.files.text.as_str())
                .block(panel("UTF-8 PREVIEW"))
                .wrap(Wrap { trim: false }),
            detail[0],
        );
    }
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(app.files.path.to_string_lossy().to_string()),
            Line::from("↑ ↓ select · Enter open · Backspace parent · a attach image"),
        ])
        .block(panel("FILE CONTROLS")),
        detail[1],
    );
}
pub fn render_image(frame: &mut Frame, area: Rect, image: &image::RgbImage) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let aspect = f64::from(image.width()) / f64::from(image.height().max(1));
    let width = f64::from(area.width)
        .min(f64::from(area.height) * 2.0 * aspect)
        .max(1.0) as u32;
    let height = (f64::from(width) / aspect).ceil().max(1.0) as u32;
    let resized =
        image::imageops::resize(image, width, height, image::imageops::FilterType::Triangle);
    for y in 0..u32::from(area.height) {
        for x in 0..width.min(u32::from(area.width)) {
            let upper = y * 2;
            if upper >= height {
                break;
            }
            let a = resized.get_pixel(x, upper);
            let b = resized.get_pixel(x, (upper + 1).min(height - 1));
            frame.buffer_mut()[(area.x + x as u16, area.y + y as u16)]
                .set_symbol("▀")
                .set_fg(Color::Rgb(a[0], a[1], a[2]))
                .set_bg(Color::Rgb(b[0], b[1], b[2]));
        }
    }
}
