//! Shared render/hit-test geometry. A click always targets the control actually drawn.
use ratatui::layout::{Constraint, Layout, Rect};
pub struct Shell {
    pub header: Rect,
    pub pages: Rect,
    pub content: Rect,
    pub notice: Rect,
    pub context: Rect,
    pub global: Rect,
    pub help: Rect,
}
pub fn layout(area: Rect) -> Shell {
    let rows = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(area);
    Shell {
        header: rows[0],
        pages: rows[1],
        content: rows[2],
        notice: rows[3],
        context: rows[4],
        global: rows[5],
        help: rows[6],
    }
}
pub fn buttons(row: Rect, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    (0..count)
        .map(|i| {
            let start = u32::from(row.width) * i as u32 / count as u32;
            let end = u32::from(row.width) * (i + 1) as u32 / count as u32;
            Rect::new(
                row.x + start as u16,
                row.y,
                (end - start) as u16,
                row.height,
            )
        })
        .collect()
}
