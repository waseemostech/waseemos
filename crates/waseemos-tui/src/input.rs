//! Keyboard editing and explicit actions; no network or filesystem side effects here.
use crate::{
    app::{App, View},
    events::Action,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
impl App {
    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => self.should_quit = true,
                KeyCode::Char('x') if self.busy => self.cancel_requested = true,
                KeyCode::Char('n') => self.new_session(),
                KeyCode::Char('s') => self.actions.push(if self.online {
                    Action::StopGateway
                } else {
                    Action::StartGateway
                }),
                KeyCode::Char('w') => self.actions.push(Action::ToggleWeb),
                KeyCode::Char('o') => self.actions.push(Action::OpenWeb),
                KeyCode::Char('p') => self.navigate(View::Providers),
                KeyCode::Char('l') => self.actions.push(Action::CodexLogin),
                _ => {}
            }
            return;
        }
        if let KeyCode::F(number) = key.code {
            match number {
                1..=7 => self.navigate(View::ALL[usize::from(number - 1)]),
                8 => self.actions.push(if self.online {
                    Action::StopGateway
                } else {
                    Action::StartGateway
                }),
                9 => self.actions.push(Action::ToggleWeb),
                10 => self.actions.push(Action::OpenWeb),
                11 => self.actions.push(Action::CodexLogin),
                12 => self.should_quit = true,
                _ => {}
            }
            return;
        }
        if self.navigation_key(key) {
            return;
        }
        self.handle_page_key(key);
    }
    pub(crate) fn handle_page_key(&mut self, key: KeyEvent) {
        match self.view {
            View::Chat => {
                if let Some(sessions) = &self.session_picker {
                    match key.code {
                        KeyCode::Esc => self.session_picker = None,
                        KeyCode::Up => {
                            self.selected_session = self.selected_session.saturating_sub(1);
                        }
                        KeyCode::Down => {
                            self.selected_session =
                                (self.selected_session + 1).min(sessions.len().saturating_sub(1));
                        }
                        KeyCode::Enter => {
                            if let Some(id) = sessions.get(self.selected_session).cloned() {
                                self.actions.push(Action::LoadSession(id));
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                match key.code {
                    KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        self.input_cursor.insert(&mut self.input, "\n")
                    }
                    KeyCode::Enter if !self.busy && !self.input.trim().is_empty() => {
                        self.actions.push(Action::Send)
                    }
                    KeyCode::PageUp => {
                        self.follow = false;
                        self.scroll = self.scroll.saturating_add(8);
                    }
                    KeyCode::PageDown => {
                        self.follow = false;
                        self.scroll = self.scroll.saturating_sub(8);
                        self.follow = self.scroll == 0;
                    }
                    _ => {
                        self.input_cursor.handle(&mut self.input, key);
                    }
                }
            }
            View::Providers => {
                if !self.provider_form.editing {
                    match key.code {
                        KeyCode::Up => {
                            self.selected_provider = self.selected_provider.saturating_sub(1);
                            self.select_provider();
                        }
                        KeyCode::Down => {
                            self.selected_provider = (self.selected_provider + 1)
                                .min(self.catalog.len().saturating_sub(1));
                            self.select_provider();
                        }
                        KeyCode::Enter => {
                            self.provider_form.editing = true;
                            self.field_cursor.end(
                                self.provider_form
                                    .fields
                                    .get(self.provider_form.focused)
                                    .map_or("", String::as_str),
                            );
                        }
                        KeyCode::Char('n') => {
                            self.provider_form = crate::providers::ProviderForm::default();
                            self.provider_form.name = "custom".into();
                            self.provider_form.fields[0] = "custom/".into();
                            self.provider_form.fields[3] = "openai-compatible".into();
                            self.provider_form.editing = true;
                            self.field_cursor.end(&self.provider_form.fields[0]);
                        }
                        _ => {}
                    }
                } else {
                    match key.code {
                        KeyCode::Esc => {
                            self.provider_form.editing = false;
                            self.provider_form.clear_secret();
                        }
                        KeyCode::Tab | KeyCode::Down => {
                            self.move_form_field(1, key.code == KeyCode::Tab)
                        }
                        KeyCode::BackTab | KeyCode::Up => {
                            self.move_form_field(-1, key.code == KeyCode::BackTab)
                        }
                        KeyCode::Enter => {
                            self.actions
                                .push(Action::SaveProvider(self.provider_form.clone()));
                            self.provider_form.clear_secret();
                            self.provider_form.editing = false;
                        }
                        KeyCode::Char(' ') if self.provider_form.focused == 5 => {
                            self.provider_form.auth_required = !self.provider_form.auth_required
                        }
                        _ if self.provider_form.focused < 5 => {
                            self.field_cursor.handle(
                                &mut self.provider_form.fields[self.provider_form.focused],
                                key,
                            );
                        }
                        _ => {}
                    }
                }
            }
            View::Settings => {
                if !self.gateway_form.editing {
                    if key.code == KeyCode::Enter {
                        self.gateway_form.editing = true;
                        self.field_cursor
                            .end(&self.gateway_form.fields[self.gateway_form.focused]);
                    }
                } else {
                    match key.code {
                        KeyCode::Esc => {
                            self.gateway_form.editing = false;
                            self.gateway_form.fields[4].clear();
                        }
                        KeyCode::Tab | KeyCode::Down => {
                            self.move_form_field(1, key.code == KeyCode::Tab)
                        }
                        KeyCode::BackTab | KeyCode::Up => {
                            self.move_form_field(-1, key.code == KeyCode::BackTab)
                        }
                        KeyCode::Enter => {
                            self.actions
                                .push(Action::SaveGateway(self.gateway_form.clone()));
                            self.gateway_form.fields[4].clear();
                            self.gateway_form.editing = false;
                        }
                        _ => {
                            self.field_cursor.handle(
                                &mut self.gateway_form.fields[self.gateway_form.focused],
                                key,
                            );
                        }
                    }
                }
            }
            View::Files => match key.code {
                KeyCode::Up => self.files.selected = self.files.selected.saturating_sub(1),
                KeyCode::Down => {
                    self.files.selected =
                        (self.files.selected + 1).min(self.files.entries.len().saturating_sub(1))
                }
                KeyCode::Enter => {
                    if let Some(entry) = self.files.entries.get(self.files.selected) {
                        self.actions.push(Action::OpenFile(entry.path.clone()));
                    }
                }
                KeyCode::Backspace if crate::controls::Control::Parent.enabled(self) => {
                    if let Some(parent) = self.files.path.parent() {
                        self.actions.push(Action::Browse(parent.into()));
                    }
                }
                KeyCode::Char('a') => {
                    if let Some(entry) = self.files.entries.get(self.files.selected) {
                        self.actions.push(Action::Attach(entry.path.clone()));
                    }
                }
                _ => {}
            },
            View::Automation => {
                if let Some(fields) = &mut self.cron_form {
                    match key.code {
                        KeyCode::Esc => self.cron_form = None,
                        KeyCode::Tab if self.cron_focus == 2 => {
                            self.focus = crate::app::Focus::Actions
                        }
                        KeyCode::BackTab if self.cron_focus == 0 => {
                            self.focus = crate::app::Focus::Pages
                        }
                        KeyCode::Tab | KeyCode::Down | KeyCode::BackTab | KeyCode::Up => {
                            self.cron_focus = (self.cron_focus
                                + if matches!(key.code, KeyCode::Up | KeyCode::BackTab) {
                                    2
                                } else {
                                    1
                                })
                                % 3;
                            self.field_cursor.end(&fields[self.cron_focus]);
                        }
                        KeyCode::Enter => {
                            self.actions.push(Action::CreateJob {
                                name: fields[0].clone(),
                                schedule: fields[1].clone(),
                                prompt: fields[2].clone(),
                            });
                            self.cron_form = None;
                        }
                        _ => {
                            self.field_cursor.handle(&mut fields[self.cron_focus], key);
                        }
                    }
                } else {
                    match key.code {
                        KeyCode::Esc => {
                            if self.pending_delete.take().is_some() {
                                self.notice = "Delete cancelled".into();
                            }
                        }
                        KeyCode::Up => {
                            self.pending_delete = None;
                            self.selected_job = self.selected_job.saturating_sub(1);
                        }
                        KeyCode::Down => {
                            self.pending_delete = None;
                            self.selected_job =
                                (self.selected_job + 1).min(self.jobs.len().saturating_sub(1));
                        }
                        KeyCode::Char('n') => {
                            self.pending_delete = None;
                            self.cron_form =
                                Some(vec![String::new(), "0 * * * * *".into(), String::new()]);
                            self.cron_focus = 0;
                            self.field_cursor.end("");
                        }
                        KeyCode::Char('r') => {
                            self.pending_delete = None;
                            self.actions.push(Action::RefreshJobs);
                        }
                        KeyCode::Enter => {
                            self.pending_delete = None;
                            if let Some(id) = self
                                .jobs
                                .get(self.selected_job)
                                .and_then(|job| job["id"].as_str())
                            {
                                self.actions.push(Action::RunJob(id.into()));
                            }
                        }
                        KeyCode::Char('d') => {
                            if let Some(job) = self.jobs.get(self.selected_job) {
                                if let Some(id) = job["id"].as_str() {
                                    if self.pending_delete.as_deref() == Some(id) {
                                        self.pending_delete = None;
                                        self.actions.push(Action::DeleteJob(id.into()));
                                    } else {
                                        let name = job["name"].as_str().unwrap_or(id);
                                        self.pending_delete = Some(id.to_owned());
                                        self.notice = format!(
                                            "Press d again to delete '{name}' (Esc to cancel)"
                                        );
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            View::Logs => match key.code {
                KeyCode::Up => self.scroll = self.scroll.saturating_add(1),
                KeyCode::Down => self.scroll = self.scroll.saturating_sub(1),
                KeyCode::PageUp => self.scroll = self.scroll.saturating_add(8),
                KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(8),
                KeyCode::End => self.scroll = 0,
                _ => {}
            },
            View::Adapters => {
                if key.code == KeyCode::Enter || key.code == KeyCode::Char('r') {
                    self.actions.push(Action::RefreshAdapters);
                }
            }
            View::Overview => {
                if key.code == KeyCode::Enter {
                    self.navigate(View::Chat);
                }
            }
        }
    }
    fn move_form_field(&mut self, direction: isize, leave_at_edge: bool) {
        let (focused, fields, count) = if self.view == View::Providers {
            (
                &mut self.provider_form.focused,
                &self.provider_form.fields,
                6,
            )
        } else {
            (
                &mut self.gateway_form.focused,
                &self.gateway_form.fields,
                self.gateway_form.fields.len(),
            )
        };
        if leave_at_edge
            && ((direction > 0 && *focused == count - 1) || (direction < 0 && *focused == 0))
        {
            self.focus = if direction > 0 {
                crate::app::Focus::Actions
            } else {
                crate::app::Focus::Pages
            };
            self.action_row = 0;
            self.selected_control = 0;
            return;
        }
        *focused = (*focused as isize + direction).rem_euclid(count as isize) as usize;
        self.field_cursor
            .end(fields.get(*focused).map_or("", String::as_str));
    }
    pub fn paste(&mut self, text: &str) {
        if self.focus != crate::app::Focus::Content {
            return;
        }
        let text: String = text
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(64 * 1024)
            .collect();
        match self.view {
            View::Chat => self.input_cursor.insert(&mut self.input, &text),
            View::Providers if self.provider_form.editing && self.provider_form.focused < 5 => {
                self.field_cursor.insert(
                    &mut self.provider_form.fields[self.provider_form.focused],
                    text.trim(),
                )
            }
            View::Settings if self.gateway_form.editing => self.field_cursor.insert(
                &mut self.gateway_form.fields[self.gateway_form.focused],
                text.trim(),
            ),
            View::Automation if self.cron_form.is_some() => {
                if let Some(fields) = &mut self.cron_form {
                    self.field_cursor
                        .insert(&mut fields[self.cron_focus], &text);
                }
            }
            _ => {}
        }
    }
}
