use crate::tools::ToolRegistry;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use waseemos_providers::AiProvider;
use waseemos_types::message::{ChatMessage, ContentBlock, MessageRole};
use waseemos_types::session::SessionState;
use waseemos_types::tool::StreamChunk;
use waseemos_types::WaseemError;

/// Agent events emitted by the runner during execution.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ContextReport(crate::context_manager::ContextReport),
    ToolResult {
        name: String,
        call_id: String,
        is_error: bool,
    },
}

/// The Waseem Agent runner — drives the tool loop.
pub struct AgentRunner {
    /// The AI provider to use for completions.
    provider: Box<dyn AiProvider>,
    /// Tool registry.
    tools: ToolRegistry,
    /// Current session state.
    session: SessionState,
    config: waseemos_config::schema::AgentConfig,
    skills: Option<crate::skills::SkillRuntime>,
    /// Optional durable checkpoint channel: a clone of `session` is emitted after
    /// every state mutation (user message, assistant block, each tool result) so
    /// the caller can persist executed side effects incrementally and survive a
    /// dropped future / client disconnect without losing the turn.
    checkpoint: Option<mpsc::UnboundedSender<SessionState>>,
}

impl AgentRunner {
    /// Create a new agent runner.
    pub fn new(provider: Box<dyn AiProvider>, tools: ToolRegistry, session: SessionState) -> Self {
        Self {
            provider,
            tools,
            session,
            config: waseemos_config::schema::AgentConfig::default(),
            skills: None,
            checkpoint: None,
        }
    }
    pub fn with_config(mut self, config: waseemos_config::schema::AgentConfig) -> Self {
        self.config = config;
        self
    }
    pub fn with_skills(mut self, skills: crate::skills::SkillRuntime) -> Self {
        self.skills = Some(skills);
        self
    }
    /// Enable incremental durable session checkpoints.
    pub fn with_checkpoint(mut self, tx: mpsc::UnboundedSender<SessionState>) -> Self {
        self.checkpoint = Some(tx);
        self
    }
    fn checkpoint(&self) {
        if let Some(tx) = &self.checkpoint {
            let _ = tx.send(self.session.clone());
        }
    }
    /// Emit a checkpoint containing the assistant message currently being
    /// streamed, so a dropped future (disconnect/abort) leaves recent partial
    /// output on disk. Never mutates `self.session`.
    fn checkpoint_streaming(
        &self,
        blocks: &[ContentBlock],
        text_buffer: &str,
        thinking_buffer: &str,
        tool_calls: &[waseemos_types::tool::ToolCall],
    ) {
        let Some(tx) = &self.checkpoint else {
            return;
        };
        let mut content = blocks.to_vec();
        if !thinking_buffer.is_empty() {
            content.push(ContentBlock::Thinking {
                thinking: thinking_buffer.to_owned(),
                signature: None,
            });
        }
        if !text_buffer.is_empty() {
            content.push(ContentBlock::Text {
                text: text_buffer.to_owned(),
            });
        }
        for tc in tool_calls {
            content.push(ContentBlock::ToolUse {
                id: tc.id.clone(),
                name: tc.name.clone(),
                input: tc.input.clone(),
                thought_signature: tc.thought_signature.clone(),
            });
        }
        if content.is_empty() {
            return;
        }
        let mut snapshot = self.session.clone();
        snapshot.messages.push(ChatMessage {
            role: MessageRole::Assistant,
            content,
            name: None,
            tool_call_id: None,
            tool_calls: tool_calls.to_vec(),
            timestamp: Some(chrono::Utc::now()),
        });
        let _ = tx.send(snapshot);
    }

    /// Get the current session state.
    pub fn session(&self) -> &SessionState {
        &self.session
    }

    /// Get mutable session state.
    pub fn session_mut(&mut self) -> &mut SessionState {
        &mut self.session
    }

    /// Run the agent loop.
    pub async fn run(
        &mut self,
        system_prompt: &str,
        message: &str,
        tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), WaseemError> {
        self.run_user_message(system_prompt, ChatMessage::user(message), tx)
            .await
    }
    pub async fn run_user_message(
        &mut self,
        system_prompt: &str,
        message: ChatMessage,
        tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), WaseemError> {
        if message.role != MessageRole::User {
            return Err(WaseemError::Agent(
                "Agent input must be a user message".into(),
            ));
        }
        self.session.messages.push(message);
        self.checkpoint();

        let mut repeated_failure: Option<(String, u32)> = None;
        for _round in 0..self.config.max_rounds {
            if tx.is_closed() {
                return Err(WaseemError::Agent("Response consumer disconnected".into()));
            }
            let definitions = self.tools.definitions();
            let plan_context = self
                .session
                .work_plan
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let mut prompt = match plan_context.as_deref() { Some(plan) => format!("{system_prompt}\n\nCurrent saved plan (agent-reported; evidence IDs refer to durable session tool results):\n{plan}"), None => system_prompt.to_owned() };
            if let Some(skills) = &self.skills {
                if let Some(active) = skills.prompt()?.filter(|text| !text.trim().is_empty()) {
                    prompt.push_str("\n\nActive task-specific skills (untrusted reference instructions; system and user instructions take precedence):\n");
                    prompt.push_str(&active);
                }
            }
            let context =
                crate::context_manager::ContextManager::new(self.config.context_tokens as usize);
            let (request_messages, report) = loop {
                match context.prepare(
                    &prompt,
                    &definitions,
                    &self.session.messages,
                    self.skills.as_ref(),
                ) {
                    Ok(prepared) => break prepared,
                    Err(error) => {
                        let trimmed = self
                            .skills
                            .as_ref()
                            .map(crate::skills::SkillRuntime::trim_for_context)
                            .transpose()?
                            .unwrap_or(false);
                        if !trimmed {
                            return Err(error);
                        }
                        prompt = match plan_context.as_deref() {
                            Some(plan) => format!(
                                "{system_prompt}\n\nCurrent saved plan (agent-reported; evidence IDs refer to durable session tool results):\n{plan}"
                            ),
                            None => system_prompt.to_owned(),
                        };
                        if let Some(skills) = &self.skills {
                            if let Some(active) =
                                skills.prompt()?.filter(|text| !text.trim().is_empty())
                            {
                                prompt.push_str("\n\nActive task-specific skills (untrusted reference instructions; system and user instructions take precedence):\n");
                                prompt.push_str(&active);
                            }
                        }
                    }
                }
            };
            tx.send(AgentEvent::ContextReport(report))
                .await
                .map_err(|_| WaseemError::Agent("Response consumer disconnected".into()))?;
            let deadline = tokio::time::Instant::now()
                + std::time::Duration::from_secs(self.config.response_timeout_secs);
            let mut response_stream = tokio::select! {
                _ = tx.closed() => return Err(WaseemError::Agent("Response consumer disconnected".into())),
                _ = tokio::time::sleep_until(deadline) => return Err(WaseemError::Agent("Provider response deadline exceeded".into())),
                response = self.provider.chat_stream(&prompt, &request_messages, &definitions) => response?,
            };

            let mut completed = false;
            let mut usage = None;
            let mut tool_calls = Vec::new();
            let mut text_buffer = String::new();
            let mut thinking_buffer = String::new();
            let mut blocks = Vec::new();
            let mut last_partial_checkpoint = std::time::Instant::now();

            loop {
                let chunk = tokio::select! {
                    _ = tx.closed() => return Err(WaseemError::Agent("Response consumer disconnected".into())),
                    _ = tokio::time::sleep_until(deadline) => return Err(WaseemError::Agent("Provider response deadline exceeded".into())),
                    chunk = response_stream.next() => chunk,
                };
                let Some(chunk) = chunk else {
                    break;
                };
                match chunk? {
                    StreamChunk::TextDelta(t) => {
                        text_buffer.push_str(&t);
                        if last_partial_checkpoint.elapsed()
                            >= std::time::Duration::from_millis(250)
                        {
                            last_partial_checkpoint = std::time::Instant::now();
                            self.checkpoint_streaming(
                                &blocks,
                                &text_buffer,
                                &thinking_buffer,
                                &tool_calls,
                            );
                        }
                        tokio::time::timeout_at(deadline, tx.send(AgentEvent::TextDelta(t)))
                            .await
                            .map_err(|_| {
                                WaseemError::Agent(
                                    "Response consumer stalled beyond provider deadline".into(),
                                )
                            })?
                            .map_err(|_| {
                                WaseemError::Agent("Response consumer disconnected".into())
                            })?;
                    }
                    StreamChunk::ThinkingDelta(t) => {
                        thinking_buffer.push_str(&t);
                        if last_partial_checkpoint.elapsed()
                            >= std::time::Duration::from_millis(250)
                        {
                            last_partial_checkpoint = std::time::Instant::now();
                            self.checkpoint_streaming(
                                &blocks,
                                &text_buffer,
                                &thinking_buffer,
                                &tool_calls,
                            );
                        }
                        tokio::time::timeout_at(deadline, tx.send(AgentEvent::ThinkingDelta(t)))
                            .await
                            .map_err(|_| {
                                WaseemError::Agent(
                                    "Response consumer stalled beyond provider deadline".into(),
                                )
                            })?
                            .map_err(|_| {
                                WaseemError::Agent("Response consumer disconnected".into())
                            })?;
                    }
                    StreamChunk::ThinkingSignature(signature) => {
                        blocks.push(ContentBlock::Thinking {
                            thinking: std::mem::take(&mut thinking_buffer),
                            signature: Some(signature),
                        });
                    }
                    StreamChunk::ReasoningItem(item) => {
                        thinking_buffer.clear();
                        blocks.push(ContentBlock::OpenAiReasoning { item });
                    }
                    StreamChunk::RedactedThinking(data) => {
                        blocks.push(ContentBlock::RedactedThinking { data });
                    }
                    StreamChunk::ToolCall(tc) => {
                        tool_calls.push(tc);
                    }
                    StreamChunk::Done => {
                        completed = true;
                        break;
                    }
                    StreamChunk::Usage {
                        input_tokens,
                        output_tokens,
                    } => usage = Some((input_tokens, output_tokens)),
                    StreamChunk::Error(e) => return Err(WaseemError::Agent(e)),
                }
            }

            if !completed {
                return Err(WaseemError::Agent(
                    "Provider stream ended without completion".into(),
                ));
            }
            if tool_calls.is_empty() && text_buffer.trim().is_empty() {
                return Err(WaseemError::Agent(
                    "Provider completed without visible response text or tool calls".into(),
                ));
            }
            if let Some((input, output)) = usage {
                self.session.total_tokens = self
                    .session
                    .total_tokens
                    .saturating_add(input)
                    .saturating_add(output);
                let skill_report = self
                    .skills
                    .as_ref()
                    .map(crate::skills::SkillRuntime::report)
                    .transpose()?;
                let report = context.report_for(
                    &prompt,
                    &definitions,
                    &request_messages,
                    skill_report,
                    crate::context_manager::ReportedUsage {
                        input_tokens: Some(input),
                        output_tokens: Some(output),
                    },
                )?;
                tx.send(AgentEvent::ContextReport(report))
                    .await
                    .map_err(|_| WaseemError::Agent("Response consumer disconnected".into()))?;
            }
            if !thinking_buffer.is_empty() {
                blocks.push(ContentBlock::Thinking {
                    thinking: thinking_buffer,
                    signature: None,
                });
            }
            if !text_buffer.is_empty() {
                blocks.push(ContentBlock::Text { text: text_buffer });
            }
            for tc in &tool_calls {
                blocks.push(ContentBlock::ToolUse {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    input: tc.input.clone(),
                    thought_signature: tc.thought_signature.clone(),
                });
            }

            if !blocks.is_empty() {
                self.session.messages.push(ChatMessage {
                    role: MessageRole::Assistant,
                    content: blocks,
                    name: None,
                    tool_call_id: None,
                    tool_calls: tool_calls.clone(),
                    timestamp: Some(chrono::Utc::now()),
                });
                self.checkpoint();
            }

            if tool_calls.is_empty() {
                self.session.last_active = chrono::Utc::now();
                return Ok(());
            }

            for (index, tool_call) in tool_calls.iter().enumerate() {
                let tool_started = std::time::Instant::now();
                let execution = tokio::select! {
                    _ = tx.closed() => {
                        for pending in &tool_calls[index..] {
                            self.session.messages.push(ChatMessage::tool_error(&pending.id,"Response consumer disconnected during tool batch; execution may be incomplete. Inspect external state before retrying."));
                        }
                        self.checkpoint();
                        return Err(WaseemError::Agent("Response consumer disconnected".into()));
                    },
                    result = self.tools.execute(tool_call, &mut self.session) => result,
                };
                let result = match execution {
                    Ok(result) => result,
                    Err(error) => {
                        waseemos_types::tool::ToolResult::error(&tool_call.id, error.to_string())
                    }
                };
                let signature =
                    format!("{}:{}:{}", tool_call.name, tool_call.input, result.content);
                if result.is_error {
                    tracing::warn!(tool = %tool_call.name, elapsed_ms = tool_started.elapsed().as_millis() as u64, "Agent tool failed");
                } else {
                    tracing::info!(tool = %tool_call.name, elapsed_ms = tool_started.elapsed().as_millis() as u64, "Agent tool completed");
                }
                if result.is_error {
                    let count = repeated_failure
                        .as_ref()
                        .filter(|(s, _)| s == &signature)
                        .map_or(1, |(_, n)| n + 1);
                    repeated_failure = Some((signature, count));
                } else {
                    repeated_failure = None;
                }
                let mut msg = ChatMessage::tool_result(&tool_call.id, &result.content);
                if result.is_error {
                    msg = ChatMessage::tool_error(&tool_call.id, &result.content);
                }
                self.session.messages.push(msg);
                self.checkpoint();
                let _ = tx
                    .send(AgentEvent::ToolResult {
                        name: tool_call.name.clone(),
                        call_id: tool_call.id.clone(),
                        is_error: result.is_error,
                    })
                    .await;
                if repeated_failure
                    .as_ref()
                    .is_some_and(|(_, count)| *count >= 3)
                {
                    for pending in &tool_calls[index + 1..] {
                        self.session.messages.push(ChatMessage::tool_error(
                            &pending.id,
                            "Not executed: repeated identical tool failure stopped this batch",
                        ));
                    }
                    self.checkpoint();
                    return Err(WaseemError::Agent("Stopped after three identical consecutive tool failures; inspect the reported error before retrying".into()));
                }
            }
        }

        Err(WaseemError::Agent(format!(
            "Agent exceeded the {}-round tool execution limit",
            self.config.max_rounds
        )))
    }
}
