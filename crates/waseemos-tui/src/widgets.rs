//! Focused setup values expose the cursor, while credentials remain masked.
use crate::{editor::Cursor, theme::*};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
pub fn field_value(value: &str, cursor: &Cursor, secret: bool) -> Line<'static> {
    let prefix = cursor.prefix(value);
    let (before, after) = if secret {
        let total = value.chars().count().min(32);
        let position = prefix.chars().count().min(total);
        ("•".repeat(position), "•".repeat(total - position))
    } else {
        (prefix.to_owned(), value[prefix.len()..].to_owned())
    };
    let mut chars = after.chars();
    let caret = chars.next().unwrap_or(' ').to_string();
    Line::from(vec![
        Span::raw("   "),
        Span::raw(before),
        Span::styled(caret, Style::default().fg(BACKGROUND).bg(ACCENT)),
        Span::raw(chars.collect::<String>()),
    ])
}
