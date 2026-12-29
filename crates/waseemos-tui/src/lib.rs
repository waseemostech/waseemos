//! WaseemOS Rust terminal control application: local services, real chat and provider setup.
mod actions;
mod agent_settings;
pub mod app;
mod brand;
mod controls;
mod editor;
mod events;
mod files;
mod input;
mod navigation;
#[cfg(test)]
mod navigation_tests;
mod pages;
mod providers;
mod settings;
mod shell;
mod theme;
pub mod ui;
mod widgets;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use events::{Action, UiEvent};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::{
    io::{self, Stdout},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, Mutex, RwLock};
use waseemos_types::WaseemError;
struct RestoreTerminal;
impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
    }
}
#[derive(Default)]
struct ActiveRun(Option<tokio::task::JoinHandle<()>>);
impl Drop for ActiveRun {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}
pub async fn run() -> Result<(), WaseemError> {
    let path = waseemos_config::paths::config_path();
    let config = waseemos_config::io::load_config(&path)?;
    run_with_config(config, path).await
}
pub async fn run_with_config(
    config: waseemos_config::WaseemosConfig,
    path: PathBuf,
) -> Result<(), WaseemError> {
    enable_raw_mode()?;
    let _restore = RestoreTerminal;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture
    )?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    let result = run_app(&mut terminal, config, path).await;
    let _ = terminal.show_cursor();
    result
}
async fn run_app(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    config: waseemos_config::WaseemosConfig,
    path: PathBuf,
) -> Result<(), WaseemError> {
    let mut app = app::App::new(config.clone(), path.clone());
    let (tx, mut rx) = mpsc::channel(256);
    let context = actions::Context {
        config: Arc::new(RwLock::new(config)),
        path,
        service: Arc::new(Mutex::new(None)),
        tx: tx.clone(),
    };
    let mut tasks = tokio::task::JoinSet::new();
    let poll = context.clone();
    tasks.spawn(async move {
        loop {
            let finished = {
                let mut owned = poll.service.lock().await;
                if owned
                    .as_ref()
                    .is_some_and(waseemos_gateway::service::GatewayService::has_exited)
                {
                    owned.take()
                } else {
                    None
                }
            };
            if let Some(mut finished) = finished {
                let result = finished
                    .stop()
                    .await
                    .map(|_| "Owned gateway server exited".to_string())
                    .map_err(|e| e.to_string());
                let _ = poll.tx.send(UiEvent::Notice(result)).await;
            }
            let start = Instant::now();
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                poll.client()
                    .await
                    .request("gateway.status", serde_json::json!({})),
            )
            .await
            .map_err(|_| "Gateway status timed out".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
            if poll
                .tx
                .send(UiEvent::Status {
                    result,
                    latency_ms: start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                })
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    let mut active = ActiveRun::default();
    let mut last_adapter_refresh = Instant::now();
    loop {
        while let Ok(event) = rx.try_recv() {
            match event {
                UiEvent::Delta(delta) => {
                    app.thinking = false;
                    app.append_delta(&delta);
                }
                UiEvent::Thinking => {
                    if !app.thinking {
                        app.thinking = true;
                        app.notice = "Thinking…".into();
                    }
                }
                UiEvent::Finished(result) => {
                    app.busy = false;
                    app.thinking = false;
                    match result {
                        Ok(()) => app.log("Agent response completed and was persisted"),
                        Err(error) => {
                            app.chat.push(app::ChatLine {
                                role: "error".into(),
                                text: error.clone(),
                            });
                            app.log(format!("Agent failed: {error}"));
                        }
                    }
                }
                UiEvent::Status { result, latency_ms } => match result {
                    Ok(status) => {
                        if !app.online {
                            app.log("Gateway authenticated and online");
                        }
                        app.online = true;
                        app.config.gateway.web_ui = status["web_ui"]
                            .as_bool()
                            .unwrap_or(app.config.gateway.web_ui);
                        app.status = Some(status);
                        app.latency.push_back(latency_ms);
                        while app.latency.len() > 96 {
                            app.latency.pop_front();
                        }
                    }
                    Err(error) => {
                        if app.online {
                            app.log(format!("Gateway went offline: {error}"));
                        }
                        app.online = false;
                        app.status = None;
                    }
                },
                UiEvent::Catalog(value) => app.apply_catalog(value),
                UiEvent::Adapters(value) => app.apply_adapter_catalog(value),
                UiEvent::Jobs(value) => {
                    app.jobs = value.as_array().cloned().unwrap_or_default();
                    app.selected_job = app.selected_job.min(app.jobs.len().saturating_sub(1));
                }
                UiEvent::Sessions(sessions) => {
                    app.selected_session = 0;
                    app.session_picker = if sessions.is_empty() {
                        None
                    } else {
                        Some(sessions)
                    };
                }
                UiEvent::SessionLoaded {
                    session_id,
                    history,
                } => {
                    app.apply_loaded_session(session_id, history);
                }
                UiEvent::Config(config) => {
                    if !app.gateway_form.editing {
                        app.gateway_form = settings::GatewayForm::from_config(&config);
                    }
                    app.config = *config;
                }
                UiEvent::Files { view, root } => {
                    app.files = view;
                    app.workspace_root = root;
                }
                UiEvent::Attachment(image) => {
                    app.attachment = Some(image);
                    app.navigate(app::View::Chat);
                }
                UiEvent::Codex(status) => app.codex_status = status,
                UiEvent::Notice(result) => {
                    let text = match result {
                        Ok(text) => text,
                        Err(error) => format!("Error: {error}"),
                    };
                    app.notice = text.clone();
                    app.log(text);
                }
            }
        }
        if app.chat.len() > 1000 {
            app.chat.drain(..app.chat.len() - 1000);
        }
        if app.view == app::View::Adapters
            && app.online
            && last_adapter_refresh.elapsed() >= Duration::from_secs(5)
        {
            app.actions.push(Action::RefreshAdapters);
            last_adapter_refresh = Instant::now();
        }
        terminal.draw(|frame| ui::render(frame, &app))?;
        if event::poll(Duration::from_millis(40))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    app.handle_key(key);
                }
                Event::Paste(text) => app.paste(&text),
                Event::Mouse(mouse) => {
                    let size = terminal.size()?;
                    app.handle_mouse(
                        mouse,
                        ratatui::layout::Rect::new(0, 0, size.width, size.height),
                    );
                }
                _ => {}
            }
        }
        if std::mem::take(&mut app.cancel_requested) && app.busy {
            let abort_client = context.client().await;
            let abort_session = app.session.clone();
            let aborted = tokio::time::timeout(
                Duration::from_secs(1),
                abort_client.request(
                    "agent.abort",
                    serde_json::json!({"session_id": abort_session}),
                ),
            )
            .await
            .is_ok_and(|res| res.is_ok_and(|v| v["aborted"].as_bool() == Some(true)));
            if let Some(task) = active.0.take() {
                if aborted {
                    let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
                } else {
                    task.abort();
                    let _ = task.await;
                }
            }
            app.busy = false;
            app.thinking = false;
            app.log(if aborted {
                "Agent abort requested cooperatively"
            } else {
                "Cancelled agent task and closed its gateway connection"
            });
            app.notice = "Agent request cancelled".into();
        }
        if app.should_quit {
            if let Some(task) = active.0.take() {
                task.abort();
                let _ = task.await;
            }
            tasks.shutdown().await;
            if let Some(mut service) = context.service.lock().await.take() {
                service.stop().await?;
            }
            return Ok(());
        }
        for action in std::mem::take(&mut app.actions) {
            if matches!(action, Action::Send) {
                if app.busy || app.input.trim().is_empty() {
                    continue;
                }
                if !app.online {
                    app.notice = "Gateway is offline. F8 starts it.".into();
                    continue;
                }
                let message = std::mem::take(&mut app.input);
                app.input_cursor.end(&app.input);
                let image = app.attachment.take();
                app.chat.push(app::ChatLine {
                    role: "user".into(),
                    text: if let Some(image) = &image {
                        format!("{message}\n[image: {}]", image.name)
                    } else {
                        message.clone()
                    },
                });
                app.chat.push(app::ChatLine {
                    role: "assistant".into(),
                    text: String::new(),
                });
                app.busy = true;
                app.follow = true;
                let ctx = context.clone();
                let session = app.session.clone();
                let model = app.config.agent.model.clone();
                active.0 = Some(tokio::spawn(async move {
                    let mut params =
                        serde_json::json!({"message":message,"session_id":session,"model":model});
                    if let Some(image) = image {
                        params["images"] =
                            serde_json::json!([{"base64":image.base64,"media_type":image.mime}]);
                    }
                    let tx = ctx.tx.clone();
                    let result = ctx
                        .client()
                        .await
                        .request_with_events("agent.send", params, |event| {
                            if event["method"] == "agent.delta" {
                                if let Some(delta) = event["params"]["delta"].as_str() {
                                    tx.try_send(UiEvent::Delta(delta.into())).map_err(|_| {
                                        WaseemError::Agent(
                                            "Terminal stream queue is full or closed".into(),
                                        )
                                    })?;
                                }
                            } else if event["method"] == "agent.thinking" {
                                let _ = tx.try_send(UiEvent::Thinking);
                            } else if event["method"] == "agent.tool" {
                                let name = event["params"]["name"].as_str().unwrap_or("tool");
                                let failed = event["params"]["is_error"].as_bool().unwrap_or(false);
                                let status = format!(
                                    "Tool {}: {name}",
                                    if failed { "failed" } else { "completed" }
                                );
                                tx.try_send(UiEvent::Notice(if failed {
                                    Err(status)
                                } else {
                                    Ok(status)
                                }))
                                .map_err(|_| {
                                    WaseemError::Agent(
                                        "Terminal progress queue is full or closed".into(),
                                    )
                                })?;
                            }
                            Ok(())
                        })
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                    let _ = ctx.tx.send(UiEvent::Finished(result)).await;
                }));
            } else {
                let ctx = context.clone();
                if matches!(action, Action::CodexLogin) {
                    app.notice =
                        "Opening official Codex login. Complete sign-in in your browser.".into();
                }
                tasks.spawn(async move {
                    let result = ctx.execute(action).await;
                    let _ = ctx.tx.send(UiEvent::Notice(result)).await;
                });
            }
        }
        while let Some(result) = tasks.try_join_next() {
            if let Err(error) = result {
                app.log(format!("Background operation failed: {error}"));
            }
        }
        tokio::task::yield_now().await;
    }
}
