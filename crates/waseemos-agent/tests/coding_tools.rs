//! Scripted provider fixtures exercise real files/subprocesses; these are not live AI.
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{collections::VecDeque, pin::Pin, sync::Mutex};
use tokio_stream::Stream;
use waseemos_agent::{
    runner::{AgentEvent, AgentRunner},
    tools::ToolRegistry,
};
use waseemos_providers::AiProvider;
use waseemos_types::{
    channel::ChannelKind,
    message::ChatMessage,
    session::{SessionKey, SessionState},
    tool::{StreamChunk, ToolCall, ToolDefinition},
    WaseemError,
};
fn session(name: &str) -> SessionState {
    SessionState::new(SessionKey::main(ChannelKind::Cli, name))
}
fn call(id: &str, name: &str, input: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        input,
        thought_signature: None,
    }
}
struct Script(Mutex<VecDeque<Vec<StreamChunk>>>);
#[async_trait]
impl AiProvider for Script {
    async fn chat_stream(
        &self,
        _: &str,
        _: &[ChatMessage],
        _: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let script = self.0.lock().unwrap().pop_front();
        Ok(match script {
            Some(chunks) => Box::pin(tokio_stream::iter(chunks.into_iter().map(Ok))),
            None => Box::pin(tokio_stream::pending()),
        })
    }
    fn provider_name(&self) -> &str {
        "scripted-fixture"
    }
    fn model_id(&self) -> &str {
        "no-ai"
    }
}
#[tokio::test]
async fn actual_rust_test_failure_edit_repair_and_plan_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    let source = "fn add(a:i32,b:i32)->i32{a-b}\n#[test]fn sums(){assert_eq!(add(2,3),5);}";
    // Each run compiles to a fresh executable name: reusing one output path
    // races with Windows releasing/scanner-locking the just-executed binary.
    let command = if cfg!(windows) {
        "$exe = \"code-tests-$([guid]::NewGuid().ToString('N')).exe\"; & rustc --test code.rs -o $exe; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; & \".\\$exe\"; exit $LASTEXITCODE"
    } else {
        "exe=\"code-tests-$$\"; rustc --test code.rs -o \"$exe\" && \"./$exe\""
    };
    let calls = vec![
        call(
            "write-code",
            "write",
            json!({"path":"code.rs","content":source}),
        ),
        call("failing-test", "exec", json!({"command":command})),
        call(
            "repair",
            "edit",
            json!({"path":"code.rs","old_text":"{a-b}","new_text":"{a+b}"}),
        ),
        call("passing-test", "exec", json!({"command":command})),
        call(
            "plan-done",
            "plan",
            json!({"steps":[{"description":"Repair addition and run the real Rust test","status":"complete","evidence":["repair","passing-test"]}]}),
        ),
    ];
    let mut script: VecDeque<_> = calls
        .into_iter()
        .map(|c| vec![StreamChunk::ToolCall(c), StreamChunk::Done])
        .collect();
    script.push_back(vec![
        StreamChunk::TextDelta("Actual Rust test passed after repair".into()),
        StreamChunk::Done,
    ]);
    let mut runner = AgentRunner::new(
        Box::new(Script(Mutex::new(script))),
        tools,
        session("coding"),
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    runner
        .run("Use real tools", "Repair the Rust function and verify", tx)
        .await
        .unwrap();
    let state = runner.session();
    let history = serde_json::to_value(&state.messages).unwrap();
    let results: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect();
    assert_eq!(results.len(), 5);
    assert_eq!(results[1]["content"][0]["is_error"], true);
    assert!(results[1]["content"][0]["content"]
        .as_str()
        .unwrap()
        .contains("FAILED"));
    assert_eq!(
        results[3]["content"][0]["is_error"], false,
        "passing test run failed: {}",
        results[3]["content"][0]["content"]
    );
    assert!(results[3]["content"][0]["content"]
        .as_str()
        .unwrap()
        .contains("1 passed"));
    assert!(std::fs::read_to_string(dir.path().join("code.rs"))
        .unwrap()
        .contains("{a+b}"));
    assert!(state.work_plan.is_some());
    let restored: SessionState =
        serde_json::from_slice(&serde_json::to_vec(state).unwrap()).unwrap();
    assert_eq!(
        restored.work_plan.unwrap().steps[0].evidence,
        ["repair", "passing-test"]
    );
    let mut failed_event = false;
    while let Some(event) = rx.recv().await {
        if matches!(event, AgentEvent::ToolResult { is_error: true, .. }) {
            failed_event = true;
        }
    }
    assert!(failed_event);
}
#[tokio::test]
async fn conflicts_scope_search_and_plan_validation_use_actual_state() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let mut tools = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    let mut state = session("files");
    let write = call(
        "create",
        "write",
        json!({"path":"file.txt","content":"alpha\nbeta\nalpha"}),
    );
    assert!(!tools.execute(&write, &mut state).await.unwrap().is_error);
    assert!(tools.execute(&write, &mut state).await.unwrap().is_error);
    let edit = call(
        "conflict",
        "edit",
        json!({"path":"file.txt","old_text":"alpha","new_text":"omega"}),
    );
    assert!(tools.execute(&edit, &mut state).await.unwrap().is_error);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("file.txt")).unwrap(),
        "alpha\nbeta\nalpha"
    );
    let search = tools
        .execute(
            &call(
                "search",
                "search",
                json!({"path":".","pattern":"alpha","max_results":1}),
            ),
            &mut state,
        )
        .await
        .unwrap();
    let found: Value = serde_json::from_str(&search.content).unwrap();
    assert_eq!(found["results"][0]["line"], 1);
    assert_eq!(found["truncated"], true);
    std::fs::write(outside.path().join("outside"), "host-file").unwrap();
    let read = call(
        "outside",
        "read",
        json!({"path":outside.path().join("outside")}),
    );
    assert!(!tools.execute(&read, &mut state).await.unwrap().is_error);
    let config = waseemos_config::schema::AgentConfig {
        access: waseemos_config::schema::AgentAccess::Workspace,
        ..Default::default()
    };
    tools.configure(&config, false);
    assert!(tools.execute(&read, &mut state).await.is_err());
    assert!(tools
        .execution_directory(&json!({"cwd":outside.path()}))
        .is_err());
    assert!(!tools
        .definitions()
        .iter()
        .any(|d| matches!(d.name.as_str(), "desktop" | "browser")));
    let forged = call(
        "plan",
        "plan",
        json!({"steps":[{"description":"Tests done","status":"complete","evidence":["made-up-result"]}]}),
    );
    assert!(tools.execute(&forged, &mut state).await.unwrap().is_error);
    assert!(state.work_plan.is_none());
}
#[tokio::test]
async fn process_output_exit_and_session_ownership_are_real() {
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    let mut state = session("process-owner");
    let script = if cfg!(windows) {
        "[Console]::Out.WriteLine('actual-output'); [Console]::Error.WriteLine('actual-error'); exit 7"
    } else {
        "echo actual-output; echo actual-error >&2; exit 7"
    };
    let start = tools
        .execute(
            &call(
                "start",
                "process",
                json!({"action":"start","command":script}),
            ),
            &mut state,
        )
        .await
        .unwrap();
    let value: Value = serde_json::from_str(&start.content).unwrap();
    let id = value["id"].as_str().unwrap();
    assert!(
        tools
            .execute(
                &call("other", "process", json!({"action":"poll","id":id})),
                &mut session("other")
            )
            .await
            .unwrap()
            .is_error
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let result = tools
                .execute(
                    &call("poll", "process", json!({"action":"poll","id":id})),
                    &mut state,
                )
                .await
                .unwrap();
            let value: Value = serde_json::from_str(&result.content).unwrap();
            if value["state"] == "exited" && value["output_complete"] == true {
                break (result, value);
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(result.0.is_error);
    assert_eq!(result.1["exit_code"], 7);
    assert!(result.1["stdout"]["text"]
        .as_str()
        .unwrap()
        .contains("actual-output"));
    assert!(result.1["stderr"]["text"]
        .as_str()
        .unwrap()
        .contains("actual-error"));
    assert!(
        !tools
            .execute(
                &call("forget", "process", json!({"action":"forget","id":id})),
                &mut state
            )
            .await
            .unwrap()
            .is_error
    );
}
#[tokio::test]
async fn disconnected_consumer_interrupts_a_pending_provider() {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let mut runner = AgentRunner::new(
        Box::new(Script(Mutex::new(VecDeque::new()))),
        ToolRegistry::new(),
        session("cancel"),
    );
    let task = tokio::spawn(async move { runner.run("", "hello", tx).await });
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    drop(rx);
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("disconnected"));
}
#[tokio::test]
async fn repeated_identical_failures_stop_with_paired_tool_history() {
    let script = (0..5)
        .map(|n| {
            vec![
                StreamChunk::ToolCall(call(&format!("missing-{n}"), "missing", json!({}))),
                StreamChunk::Done,
            ]
        })
        .collect();
    let mut runner = AgentRunner::new(
        Box::new(Script(Mutex::new(script))),
        ToolRegistry::new(),
        session("loop"),
    );
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    assert!(runner
        .run("", "hello", tx)
        .await
        .unwrap_err()
        .to_string()
        .contains("three identical"));
    assert_eq!(runner.session().messages.len(), 7);
}
#[test]
fn context_budget_includes_schema_and_keeps_complete_newest_turn() {
    let messages = vec![
        ChatMessage::user("x".repeat(10000)),
        ChatMessage::assistant("old"),
        ChatMessage::user("current"),
        ChatMessage::tool_result("id", "actual result"),
    ];
    let kept = waseemos_agent::context_guard::budget_history("instructions", &[], &messages, 1000)
        .unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(messages.len(), 4);
    assert!(waseemos_agent::context_guard::budget_history(
        &"x".repeat(10000),
        &[],
        &messages,
        1000
    )
    .is_err());
}

#[tokio::test]
async fn provider_deadline_and_backpressure_are_bounded() {
    let config = waseemos_config::schema::AgentConfig {
        response_timeout_secs: 1,
        ..Default::default()
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let script = vec![vec![
        StreamChunk::TextDelta("first".into()),
        StreamChunk::TextDelta("blocked".into()),
        StreamChunk::Done,
    ]]
    .into();
    let mut runner = AgentRunner::new(
        Box::new(Script(Mutex::new(script))),
        ToolRegistry::new(),
        session("backpressure"),
    )
    .with_config(config);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        runner.run("", "hello", tx),
    )
    .await
    .unwrap();
    assert!(result.unwrap_err().to_string().contains("deadline"));
}

#[tokio::test]
async fn cancellation_during_real_command_pairs_unfinished_batch_results() {
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    let command = if cfg!(windows) {
        "Set-Content -LiteralPath started.txt -Value started; Start-Sleep -Seconds 20"
    } else {
        "echo started > started.txt; sleep 20"
    };
    let calls = vec![
        StreamChunk::ToolCall(call("slow", "exec", json!({"command":command}))),
        StreamChunk::ToolCall(call(
            "never",
            "write",
            json!({"path":"must-not-exist.txt","content":"unexpected"}),
        )),
        StreamChunk::Done,
    ];
    let mut runner = AgentRunner::new(
        Box::new(Script(Mutex::new(vec![calls].into()))),
        tools,
        session("cancel-batch"),
    );
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    let worker = tokio::spawn(async move {
        let result = runner.run("", "run command", tx).await;
        (result, runner.session().clone())
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !dir.path().join("started.txt").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    drop(rx);
    let (result, state) = tokio::time::timeout(std::time::Duration::from_secs(3), worker)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_err());
    assert_eq!(state.messages.len(), 4);
    for message in &state.messages[2..] {
        assert!(matches!(
            &message.content[0],
            waseemos_types::message::ContentBlock::ToolResult { is_error: true, .. }
        ));
    }
    assert!(!dir.path().join("must-not-exist.txt").exists());
}

#[tokio::test]
async fn durable_checkpoints_record_executed_tool_side_effect() {
    use tokio::sync::mpsc;
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    let marker = dir.path().join("journal-marker.txt");
    let command = if cfg!(windows) {
        format!("Set-Content -Path '{}' -Value 'done'", marker.display())
    } else {
        format!("printf done > '{}'", marker.display())
    };
    let script = Script(Mutex::new(VecDeque::from([
        vec![
            StreamChunk::ToolCall(call("c1", "exec", json!({"command": command}))),
            StreamChunk::Done,
        ],
        vec![StreamChunk::TextDelta("finished".into()), StreamChunk::Done],
    ])));
    let (ckpt_tx, mut ckpt_rx) = mpsc::unbounded_channel();
    let mut runner =
        AgentRunner::new(Box::new(script), tools, session("journal")).with_checkpoint(ckpt_tx);
    let (tx, _rx) = mpsc::channel(64);
    runner.run("", "write marker", tx).await.unwrap();
    assert!(marker.exists(), "Real tool side effect must have happened");
    let mut saw_user = false;
    let mut saw_success_tool_result = false;
    let mut saw_final_text = false;
    while let Ok(state) = ckpt_rx.try_recv() {
        if state
            .messages
            .iter()
            .any(|m| m.role == waseemos_types::message::MessageRole::User)
        {
            saw_user = true;
        }
        if state.messages.iter().any(|m| {
            m.content.iter().any(|b| {
                matches!(
                    b,
                    waseemos_types::message::ContentBlock::ToolResult {
                        is_error: false,
                        ..
                    }
                )
            })
        }) {
            saw_success_tool_result = true;
        }
        if state.messages.iter().any(|m| {
            m.content.iter().any(|b| {
                matches!(b, waseemos_types::message::ContentBlock::Text { text } if text == "finished")
            })
        }) {
            saw_final_text = true;
        }
    }
    assert!(saw_user, "User message checkpoint missing");
    assert!(
        saw_success_tool_result,
        "Executed tool result checkpoint missing"
    );
    assert!(saw_final_text, "Final assistant text checkpoint missing");
}
