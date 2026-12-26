//! Shared terminal design tokens, colored operator deck with blue, cyan and Rust amber accents.
use ratatui::{
    style::{Color, Style},
    widgets::{Block, BorderType, Borders},
};
pub const BACKGROUND: Color = Color::Rgb(8, 12, 20);
pub const PANEL: Color = Color::Rgb(14, 20, 32);
pub const BORDER: Color = Color::Rgb(54, 68, 92);
pub const ACCENT: Color = Color::Rgb(103, 185, 255);
pub const TEXT: Color = Color::Rgb(230, 237, 247);
pub const SECONDARY: Color = Color::Rgb(158, 174, 198);
pub const ERROR: Color = Color::Rgb(255, 119, 133);
pub const WARM: Color = Color::Rgb(247, 183, 91);
pub fn panel(title: &str) -> Block<'_> {
    Block::default()
        .title(format!(" {title} "))
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(PANEL).fg(TEXT))
}
pub fn focused_panel(title: &str, focused: bool) -> Block<'_> {
    panel(title).border_style(Style::default().fg(if focused { ACCENT } else { BORDER }))
}
