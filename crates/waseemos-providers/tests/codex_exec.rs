//! Real process-path regression for the Codex CLI inference adapter.
//!
//! Uses a test-only process-protocol helper executable as `WASEEMOS_CODEX_PATH`
//! (explicit test fixture, never product code). The helper speaks the real
//! `codex login status` / `codex exec --json` CLI contract: exit codes,
//! stdin prompt, JSONL events on stdout. It records invocations and the
//! received prompt to disk so tests assert the actual subprocess protocol.
use futures_util::StreamExt;
use waseemos_config::WaseemosConfig;
use waseemos_providers::{create_provider, AiProvider};
use waseemos_types::{model::ModelId, session::ThinkingLevel, tool::StreamChunk};

#[cfg(windows)]
fn helper_script(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("codex-fixture.cmd");
    let body = concat!(
        "@echo off\r\n",
        "setlocal\r\n",
        "if /i \"%~1\"==\"login\" if /i \"%~2\"==\"status\" goto :status\r\n",
        "if /i \"%~1\"==\"exec\" goto :exec\r\n",
        "exit /b 2\r\n",
        ":status\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\signed_in\" (\r\n",
        "  echo Logged in using ChatGPT\r\n",
        "  exit /b 0\r\n",
        ")\r\n",
        "echo Codex CLI is installed but is not signed in. >&2\r\n",
        "exit /b 1\r\n",
        ":exec\r\n",
        "echo %*>> \"%WASEEM_FIXTURE_DIR%\\exec_args.log\"\r\n",
        "more > \"%WASEEM_FIXTURE_DIR%\\prompt.txt\"\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\fail\" (\r\n",
        "  echo {\"type\":\"error\",\"message\":\"fixture turn failure\"}\r\n",
        "  exit /b 1\r\n",
        ")\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\badjson\" (\r\n",
        "  echo this is not json\r\n",
        "  exit /b 0\r\n",
        ")\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\silent\" exit /b 0\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\turnfailed\" (\r\n",
        "  echo {\"type\":\"turn.failed\",\"error\":{\"message\":\"fixture turn failed\"}}\r\n",
        "  exit /b 1\r\n",
        ")\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\reconnect\" echo {\"type\":\"error\",\"message\":\"Reconnecting... 1/5 fixture transient\"}\r\n",
        "echo {\"type\":\"thread.started\",\"thread_id\":\"fixture\"}\r\n",
        "echo {\"type\":\"turn.started\"}\r\n",
        "echo {\"type\":\"item.updated\",\"item\":{\"id\":\"m0\",\"type\":\"agent_message\",\"text\":\"FIX\"}}\r\n",
        "echo {\"type\":\"item.completed\",\"item\":{\"id\":\"m0\",\"type\":\"agent_message\",\"text\":\"FIXTURE_OK\"}}\r\n",
        "echo {\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}\r\n",
        "exit /b 0\r\n",
    );
    std::fs::write(&path, body).unwrap();
    path
}

#[cfg(not(windows))]
fn helper_script(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("codex-fixture");
    let body = concat!(
        "#!/bin/sh\n",
        "DIR=\"$WASEEM_FIXTURE_DIR\"\n",
        "if [ \"$1\" = \"login\" ] && [ \"$2\" = \"status\" ]; then\n",
        "  if [ -f \"$DIR/signed_in\" ]; then echo \"Logged in using ChatGPT\"; exit 0; fi\n",
        "  echo \"Codex CLI is installed but is not signed in.\" >&2\n",
        "  exit 1\n",
        "fi\n",
        "if [ \"$1\" = \"exec\" ]; then\n",
        "  echo \"$*\" >> \"$DIR/exec_args.log\"\n",
        "  cat > \"$DIR/prompt.txt\"\n",
        "  if [ -f \"$DIR/fail\" ]; then echo '{\"type\":\"error\",\"message\":\"fixture turn failure\"}'; exit 1; fi\n",
        "  if [ -f \"$DIR/badjson\" ]; then echo 'this is not json'; exit 0; fi\n",
        "  if [ -f \"$DIR/silent\" ]; then exit 0; fi\n",
        "  if [ -f \"$DIR/turnfailed\" ]; then echo '{\"type\":\"turn.failed\",\"error\":{\"message\":\"fixture turn failed\"}}'; exit 1; fi\n",
        "  if [ -f \"$DIR/reconnect\" ]; then echo '{\"type\":\"error\",\"message\":\"Reconnecting... 1/5 fixture transient\"}'; fi\n",
        "  echo '{\"type\":\"thread.started\",\"thread_id\":\"fixture\"}'\n",
        "  echo '{\"type\":\"turn.started\"}'\n",
        "  echo '{\"type\":\"item.updated\",\"item\":{\"id\":\"m0\",\"type\":\"agent_message\",\"text\":\"FIX\"}}'\n",
        "  echo '{\"type\":\"item.completed\",\"item\":{\"id\":\"m0\",\"type\":\"agent_message\",\"text\":\"FIXTURE_OK\"}}'\n",
        "  echo '{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}'\n",
        "  exit 0\n",
        "fi\n",
        "exit 2\n",
    );
    std::fs::write(&path, body).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

async fn collect(
    provider: &dyn AiProvider,
) -> Vec<Result<StreamChunk, waseemos_types::WaseemError>> {
    let stream = provider
        .chat_stream(
            "Be brief.",
            &[waseemos_types::message::ChatMessage::user(
                "What is 7 plus 8?",
            )],
            &[],
        )
        .await
        .expect("stream must start");
    stream.collect().await
}

fn text_of(chunks: &[Result<StreamChunk, waseemos_types::WaseemError>]) -> String {
    chunks
        .iter()
        .filter_map(|chunk| match chunk {
            Ok(StreamChunk::TextDelta(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Decode the argv line recorded by the fixture back to the argument values
/// the adapter passed. On Windows, `Command` quotes arguments for `.cmd`
/// targets by wrapping them in `"` and doubling embedded quotes (batch
/// escaping); `%*` records that raw form. Real PE executables receive the
/// standard MSVCRT quoting instead, which the Codex CLI parses normally.
#[cfg(windows)]
fn decode_recorded_args(line: &str) -> String {
    line.split_whitespace()
        .map(|token| {
            if token.len() >= 2 && token.starts_with('"') && token.ends_with('"') {
                token[1..token.len() - 1].replace("\"\"", "\"")
            } else {
                token.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(not(windows))]
fn decode_recorded_args(line: &str) -> String {
    line.to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_exec_adapter_speaks_the_real_cli_process_protocol() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = helper_script(dir.path());
    std::env::set_var("WASEEMOS_CODEX_PATH", &fixture);
    std::env::set_var("WASEEM_FIXTURE_DIR", dir.path());
    let signed_in = dir.path().join("signed_in");
    let args_log = dir.path().join("exec_args.log");
    let prompt_file = dir.path().join("prompt.txt");
    let model = ModelId::new("codex", "fixture-model");

    // 1. Signed out: honest auth error before any exec turn.
    let provider = create_provider(&WaseemosConfig::default(), &model)
        .await
        .unwrap();
    let error = provider
        .chat_stream("", &[waseemos_types::message::ChatMessage::user("hi")], &[])
        .await
        .err()
        .expect("signed-out Codex must fail");
    assert!(error.to_string().contains("not signed in"), "{error}");
    assert!(!args_log.exists());

    // 2. Signed in: real subprocess turn, streamed suffix deltas, usage, Done.
    std::fs::write(&signed_in, "1").unwrap();
    let chunks = collect(provider.as_ref()).await;
    assert!(chunks.iter().all(|c| c.is_ok()), "{chunks:?}");
    assert_eq!(text_of(&chunks), "FIXTURE_OK");
    assert!(matches!(
        chunks.get(chunks.len() - 2),
        Some(Ok(StreamChunk::Usage {
            input_tokens: 10,
            output_tokens: 2
        }))
    ));
    assert!(matches!(chunks.last(), Some(Ok(StreamChunk::Done))));
    let args = std::fs::read_to_string(&args_log).unwrap();
    assert_eq!(
        decode_recorded_args(args.lines().next().unwrap()),
        "exec --json --color never --skip-git-repo-check --ephemeral -s read-only -m fixture-model -",
        "{args}"
    );
    let prompt = std::fs::read_to_string(&prompt_file).unwrap();
    assert!(prompt.contains("Be brief."), "{prompt}");
    assert!(prompt.contains("User: What is 7 plus 8?"), "{prompt}");

    // 3. Explicit thinking maps to the real CLI config override.
    let mut config = WaseemosConfig::default();
    config.agent.thinking = Some(ThinkingLevel::High);
    let thinking_provider = create_provider(&config, &model).await.unwrap();
    let chunks = collect(thinking_provider.as_ref()).await;
    assert!(chunks.iter().all(|c| c.is_ok()), "{chunks:?}");
    let args = std::fs::read_to_string(&args_log).unwrap();
    assert_eq!(
        decode_recorded_args(args.lines().last().unwrap()),
        "exec --json --color never --skip-git-repo-check --ephemeral -s read-only -m fixture-model -c model_reasoning_effort=\"high\" -",
        "{args}"
    );
    config.agent.thinking = Some(ThinkingLevel::ExtraHigh);
    let xhigh_provider = create_provider(&config, &model).await.unwrap();
    let chunks = collect(xhigh_provider.as_ref()).await;
    assert!(chunks.iter().all(|c| c.is_ok()), "{chunks:?}");
    let args = std::fs::read_to_string(&args_log).unwrap();
    assert_eq!(
        decode_recorded_args(args.lines().last().unwrap()),
        "exec --json --color never --skip-git-repo-check --ephemeral -s read-only -m fixture-model -c model_reasoning_effort=\"xhigh\" -",
        "{args}"
    );

    // 3b. Transient CLI reconnect `error` events (observed live: the CLI
    // retries dropped upstream connections) must not abort a turn that the
    // CLI goes on to complete successfully.
    std::fs::write(dir.path().join("reconnect"), "1").unwrap();
    let chunks = collect(provider.as_ref()).await;
    assert!(chunks.iter().all(|c| c.is_ok()), "{chunks:?}");
    assert_eq!(text_of(&chunks), "FIXTURE_OK");
    assert!(matches!(chunks.last(), Some(Ok(StreamChunk::Done))));
    std::fs::remove_file(dir.path().join("reconnect")).unwrap();

    // 4. Terminal CLI failures, non-JSON output and silent exits fail honestly.
    std::fs::write(dir.path().join("fail"), "1").unwrap();
    let error = collect(provider.as_ref())
        .await
        .into_iter()
        .find_map(|c| c.err())
        .expect("error event must surface");
    assert!(
        error.to_string().contains("fixture turn failure"),
        "{error}"
    );
    assert!(
        error.to_string().contains("without a completed turn"),
        "{error}"
    );
    std::fs::remove_file(dir.path().join("fail")).unwrap();
    std::fs::write(dir.path().join("turnfailed"), "1").unwrap();
    let error = collect(provider.as_ref())
        .await
        .into_iter()
        .find_map(|c| c.err())
        .expect("turn.failed must surface");
    assert!(error.to_string().contains("fixture turn failed"), "{error}");
    std::fs::remove_file(dir.path().join("turnfailed")).unwrap();
    std::fs::write(dir.path().join("badjson"), "1").unwrap();
    let error = collect(provider.as_ref())
        .await
        .into_iter()
        .find_map(|c| c.err())
        .expect("non-JSON output must surface");
    assert!(error.to_string().contains("non-JSON"), "{error}");
    std::fs::remove_file(dir.path().join("badjson")).unwrap();
    std::fs::write(dir.path().join("silent"), "1").unwrap();
    let error = collect(provider.as_ref())
        .await
        .into_iter()
        .find_map(|c| c.err())
        .expect("silent exit must surface");
    assert!(
        error.to_string().contains("without a completed turn"),
        "{error}"
    );
    std::fs::remove_file(dir.path().join("silent")).unwrap();

    // 5. Codex rejects API-key/endpoint configuration: account login only.
    for mutate in [
        |p: &mut waseemos_config::schema::ProviderConfig| {
            p.base_url = Some("https://example.test/v1".into());
        },
        |p: &mut waseemos_config::schema::ProviderConfig| {
            p.api_key = Some("sk-test".into());
        },
        |p: &mut waseemos_config::schema::ProviderConfig| {
            p.request_options
                .insert("temperature".into(), serde_json::json!(0.5));
        },
    ] {
        let mut config = WaseemosConfig::default();
        let mut options = waseemos_config::schema::ProviderConfig::default();
        mutate(&mut options);
        config.providers.insert("codex".into(), options);
        let error = create_provider(&config, &model).await.err().unwrap();
        assert!(
            error.to_string().contains("official CLI account login"),
            "{error}"
        );
    }
}
