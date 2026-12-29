//! Shared terminal tokens aligned with the Obsidian & Indigo web workspace.
use ratatui::{
    style::{Color, Style},
    widgets::{Block, BorderType, Borders},
};
pub const BACKGROUND: Color = Color::Rgb(19, 19, 22);
pub const PANEL: Color = Color::Rgb(31, 31, 34);
pub const BORDER: Color = Color::Rgb(70, 69, 84);
pub const ACCENT: Color = Color::Rgb(195, 192, 255);
pub const TEXT: Color = Color::Rgb(228, 225, 230);
pub const SECONDARY: Color = Color::Rgb(199, 196, 215);
pub const ERROR: Color = Color::Rgb(255, 180, 171);
pub const WARM: Color = Color::Rgb(255, 183, 125);
pub const SUCCESS: Color = Color::Rgb(107, 216, 203);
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
