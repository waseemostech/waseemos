//! Focus and pointer navigation; editing and service execution stay in their own modules.
use crate::{
    app::{App, Focus, View},
    controls::{self, Control},
    shell,
};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

impl App {
    fn row_controls(&self) -> Vec<Control> {
        if self.action_row == 0 {
            controls::context(self)
        } else {
            controls::GLOBAL.to_vec()
        }
    }
    pub(crate) fn navigation_key(&mut self, key: KeyEvent) -> bool {
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
            && (self.focus != Focus::Content || !self.editing())
        {
            self.focus = match (self.focus, key.code == KeyCode::Tab) {
                (Focus::Pages, true) | (Focus::Actions, false) => Focus::Content,
                (Focus::Content, true) | (Focus::Pages, false) => Focus::Actions,
                _ => Focus::Pages,
            };
            if self.focus == Focus::Actions {
                self.action_row = usize::from(key.code == KeyCode::BackTab);
                self.selected_control = 0;
            }
            return true;
        }
        match self.focus {
            Focus::Pages => {
                let index = View::ALL
                    .iter()
                    .position(|view| *view == self.view)
                    .unwrap_or(0);
                match key.code {
                    KeyCode::Left | KeyCode::Right => {
                        let step = if key.code == KeyCode::Left {
                            View::ALL.len() - 1
                        } else {
                            1
                        };
                        self.navigate(View::ALL[(index + step) % View::ALL.len()]);
                        self.focus = Focus::Pages;
                    }
                    KeyCode::Enter | KeyCode::Down => self.focus = Focus::Content,
                    KeyCode::Up => {
                        self.focus = Focus::Actions;
                        self.action_row = 1;
                    }
                    _ => {}
                }
                true
            }
            Focus::Actions => {
                let controls = self.row_controls();
                self.selected_control = self.selected_control.min(controls.len().saturating_sub(1));
                match key.code {
                    KeyCode::Left | KeyCode::Right if !controls.is_empty() => {
                        let step = if key.code == KeyCode::Left {
                            controls.len() - 1
                        } else {
                            1
                        };
                        self.selected_control = (self.selected_control + step) % controls.len();
                    }
                    KeyCode::Up if self.action_row == 1 => {
                        self.action_row = 0;
                        self.selected_control = 0;
                    }
                    KeyCode::Up => self.focus = Focus::Content,
                    KeyCode::Down if self.action_row == 0 => {
                        self.action_row = 1;
                        self.selected_control = 0;
                    }
                    KeyCode::Down | KeyCode::Esc => self.focus = Focus::Pages,
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if let Some(control) = controls.get(self.selected_control) {
                            self.activate(*control);
                        }
                    }
                    _ => {}
                }
                true
            }
            Focus::Content => {
                if key.code == KeyCode::Esc
                    && !self.editing()
                    && self.pending_delete.is_none()
                    && self.session_picker.is_none()
                {
                    self.focus = Focus::Pages;
                    return true;
                }
                false
            }
        }
    }
    pub(crate) fn handle_mouse(&mut self, mouse: MouseEvent, area: Rect) {
        if area.width < 70 || area.height < 22 {
            return;
        }
        let layout = shell::layout(area);
        let point = Position::new(mouse.column, mouse.row);
        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) && layout.content.contains(point)
        {
            let code = match (self.view, mouse.kind) {
                (View::Chat | View::Logs, MouseEventKind::ScrollUp) => KeyCode::PageUp,
                (View::Chat | View::Logs, _) => KeyCode::PageDown,
                (_, MouseEventKind::ScrollUp) => KeyCode::Up,
                _ => KeyCode::Down,
            };
            if !self.editing() {
                self.handle_page_key(KeyEvent::from(code));
            }
            return;
        }
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        for (index, rect) in shell::buttons(layout.pages, View::ALL.len())
            .iter()
            .enumerate()
        {
            if rect.contains(point) {
                self.navigate(View::ALL[index]);
                self.focus = Focus::Pages;
                return;
            }
        }
        for (row, rect, controls) in [
            (0, layout.context, controls::context(self)),
            (1, layout.global, controls::GLOBAL.to_vec()),
        ] {
            for (index, rect) in shell::buttons(rect, controls.len()).iter().enumerate() {
                if rect.contains(point) {
                    self.focus = Focus::Actions;
                    self.action_row = row;
                    self.selected_control = index;
                    self.activate(controls[index]);
                    return;
                }
            }
        }
        if layout.content.contains(point) {
            self.focus = Focus::Content;
            if self.editing() {
                return;
            }
            let (percent, selected, count) = match self.view {
                View::Providers => (28, self.selected_provider, self.catalog.len()),
                View::Files => (35, self.files.selected, self.files.entries.len()),
                View::Automation => (40, self.selected_job, self.jobs.len()),
                _ => return,
            };
            let column = ratatui::layout::Layout::horizontal([
                ratatui::layout::Constraint::Percentage(percent),
                ratatui::layout::Constraint::Min(0),
            ])
            .split(layout.content)[0];
            let inside = Rect::new(
                column.x + 1,
                column.y + 1,
                column.width.saturating_sub(2),
                column.height.saturating_sub(2),
            );
            if inside.contains(point) {
                let offset = selected
                    .saturating_add(1)
                    .saturating_sub(usize::from(inside.height));
                let index = offset + usize::from(point.y - inside.y);
                if index < count {
                    match self.view {
                        View::Providers => {
                            self.selected_provider = index;
                            self.select_provider();
                        }
                        View::Files => self.files.selected = index,
                        View::Automation => self.selected_job = index,
                        _ => {}
                    }
                }
            }
        }
    }
}
