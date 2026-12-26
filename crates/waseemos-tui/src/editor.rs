//! UTF-8 cursor editing shared by the composer and private setup fields.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Default)]
pub struct Cursor {
    offset: usize,
}
impl Cursor {
    pub fn end(&mut self, text: &str) {
        self.offset = text.len();
    }
    pub fn prefix<'a>(&self, text: &'a str) -> &'a str {
        let mut end = self.offset.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }
    pub fn insert(&mut self, text: &mut String, value: &str) {
        self.offset = self.prefix(text).len();
        text.insert_str(self.offset, value);
        self.offset += value.len();
    }
    pub fn handle(&mut self, text: &mut String, key: KeyEvent) -> bool {
        self.offset = self.prefix(text).len();
        let previous = || {
            text[..self.offset]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i)
        };
        let next = || {
            text[self.offset..]
                .chars()
                .next()
                .map_or(self.offset, |c| self.offset + c.len_utf8())
        };
        match key.code {
            KeyCode::Left => self.offset = previous(),
            KeyCode::Right => self.offset = next(),
            KeyCode::Home => self.offset = text[..self.offset].rfind('\n').map_or(0, |i| i + 1),
            KeyCode::End => {
                self.offset += text[self.offset..]
                    .find('\n')
                    .unwrap_or(text.len() - self.offset)
            }
            KeyCode::Up | KeyCode::Down => {
                let start = text[..self.offset].rfind('\n').map_or(0, |i| i + 1);
                let column = text[start..self.offset].chars().count();
                let target = if key.code == KeyCode::Up {
                    if start == 0 {
                        return true;
                    }
                    text[..start - 1].rfind('\n').map_or(0, |i| i + 1)
                } else {
                    let Some(end) = text[self.offset..].find('\n') else {
                        return true;
                    };
                    self.offset + end + 1
                };
                self.offset = target
                    + text[target..]
                        .split('\n')
                        .next()
                        .unwrap_or_default()
                        .char_indices()
                        .nth(column)
                        .map_or_else(
                            || text[target..].find('\n').unwrap_or(text.len() - target),
                            |(i, _)| i,
                        );
            }
            KeyCode::Backspace if self.offset > 0 => {
                let start = previous();
                text.drain(start..self.offset);
                self.offset = start;
            }
            KeyCode::Backspace => {}
            KeyCode::Delete => {
                let end = next();
                text.drain(self.offset..end);
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control() =>
            {
                self.insert(text, &c.to_string())
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    #[test]
    fn editing_unicode_keeps_valid_boundaries_and_inserts_at_cursor() {
        let mut cursor = Cursor::default();
        let mut text = String::new();
        cursor.insert(&mut text, "A中🙂Z");
        cursor.handle(&mut text, key(KeyCode::Left));
        cursor.handle(&mut text, key(KeyCode::Backspace));
        cursor.insert(&mut text, "é");
        assert_eq!(text, "A中éZ");
        cursor.handle(&mut text, key(KeyCode::Home));
        cursor.handle(&mut text, key(KeyCode::Delete));
        assert_eq!(text, "中éZ");
        assert_eq!(cursor.prefix(&text), "");
    }
    #[test]
    fn vertical_movement_stays_on_logical_lines_and_clamps_short_lines() {
        let mut cursor = Cursor::default();
        let mut text = "long中\nx\nhello".to_owned();
        cursor.end(&text);
        cursor.handle(&mut text, key(KeyCode::Up));
        assert_eq!(cursor.prefix(&text), "long中\nx");
        cursor.handle(&mut text, key(KeyCode::Up));
        assert_eq!(cursor.prefix(&text), "l");
        cursor.handle(&mut text, key(KeyCode::Down));
        cursor.insert(&mut text, "!");
        assert_eq!(text, "long中\nx!\nhello");
    }
}
