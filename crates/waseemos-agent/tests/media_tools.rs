//! Integration tests for the opt-in media tools (`W-P1-07`): `audio`, `video`
//! and `transcribe`.
//!
//! Real `ffmpeg`/`ffprobe` binaries are required for the media pipeline tests
//! (resolved from `WASEEMOS_TEST_FFMPEG` / `WASEEMOS_TEST_FFPROBE` or PATH;
//! missing prerequisites fail loudly). The hosted transcription test uses a
//! real local HTTP fixture; the local whisper test uses a test-only process
//! fixture that writes the real output file `whisper.cpp` would produce.

use async_trait::async_trait;
use axum::{body::Bytes, extract::State, routing::post, Json, Router};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_stream::Stream;
use waseemos_agent::{runner::AgentRunner, tools::ToolRegistry};
use waseemos_config::schema::{
    AgentAccess, AgentConfig, MediaToolsConfig, MediaTranscriptionBackend, TranscriptionToolsConfig,
};
use waseemos_media::{probe_tool_version, run_with_timeout, MediaBinaries};
use waseemos_providers::AiProvider;
use waseemos_types::{
    channel::ChannelKind,
    message::ChatMessage,
    session::{SessionKey, SessionState},
    tool::{StreamChunk, ToolCall, ToolDefinition, ToolResult},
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

async fn require_media() -> MediaBinaries {
    let ffmpeg = std::env::var("WASEEMOS_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string());
    let ffprobe = std::env::var("WASEEMOS_TEST_FFPROBE").unwrap_or_else(|_| "ffprobe".to_string());
    if let Err(error) = probe_tool_version(&ffmpeg).await {
        panic!("media tool tests require real ffmpeg/ffprobe on PATH or WASEEMOS_TEST_FFMPEG/WASEEMOS_TEST_FFPROBE: {error}");
    }
    if let Err(error) = probe_tool_version(&ffprobe).await {
        panic!("media tool tests require real ffprobe on PATH or WASEEMOS_TEST_FFPROBE: {error}");
    }
    MediaBinaries {
        ffmpeg,
        ffprobe,
        timeout: Duration::from_secs(120),
    }
}

fn enabled_media(bins: &MediaBinaries) -> MediaToolsConfig {
    MediaToolsConfig {
        enabled: true,
        ffmpeg_path: bins.ffmpeg.clone(),
        ffprobe_path: bins.ffprobe.clone(),
        timeout_secs: 120,
        ..Default::default()
    }
}

async fn ffmpeg(bins: &MediaBinaries, args: &[&str]) {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    run_with_timeout(&bins.ffmpeg, &owned, Duration::from_secs(90))
        .await
        .unwrap_or_else(|error| panic!("fixture generation failed: {error}"));
}

async fn generate_tone(bins: &MediaBinaries, path: &Path, seconds: f64) {
    let duration = format!("{seconds}");
    ffmpeg(
        bins,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=1000:duration={duration}"),
            "-ar",
            "44100",
            "-ac",
            "2",
            "-y",
            &path.to_string_lossy(),
        ],
    )
    .await;
}

async fn generate_av(bins: &MediaBinaries, path: &Path, seconds: f64, with_audio: bool) {
    let duration = format!("{seconds}");
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        format!("testsrc=size=320x240:rate=30:duration={duration}"),
    ];
    if with_audio {
        args.extend([
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            format!("sine=frequency=440:duration={duration}"),
            "-c:a".to_string(),
            "aac".to_string(),
            "-shortest".to_string(),
        ]);
    }
    args.extend([
        "-c:v".to_string(),
        "libx264".to_string(),
        "-preset".to_string(),
        "ultrafast".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-y".to_string(),
        path.to_string_lossy().into_owned(),
    ]);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    ffmpeg(bins, &refs).await;
}

fn parse_result(result: &ToolResult) -> Value {
    assert!(!result.is_error, "tool failed: {}", result.content);
    serde_json::from_str(&result.content)
        .unwrap_or_else(|error| panic!("tool result is not JSON ({error}): {}", result.content))
}

fn write_whisper_fixture(dir: &Path) -> std::path::PathBuf {
    #[cfg(windows)]
    let (path, body) = (
        dir.join("fake-whisper.cmd"),
        "@echo off\r\nsetlocal\r\n>\"%~7.txt\" echo hello from local whisper\r\n",
    );
    #[cfg(unix)]
    let (path, body) = (
        dir.join("fake-whisper.sh"),
        "#!/bin/sh\nPREFIX=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -of) PREFIX=\"$2\"; shift 2 ;;\n    *) shift ;;\n  esac\ndone\nprintf 'hello from local whisper\\n' > \"$PREFIX.txt\"\n",
    );
    std::fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
    }
    path
}

#[derive(Clone)]
struct HostedFixture {
    requests: Arc<Mutex<Vec<String>>>,
}

async fn hosted_handler(State(state): State<HostedFixture>, body: Bytes) -> Json<Value> {
    let text = String::from_utf8_lossy(&body).to_string();
    state.requests.lock().unwrap().push(text.clone());
    let lower = text.to_ascii_lowercase();
    if lower.contains("verbose_json") {
        Json(json!({
            "task": "transcribe",
            "language": "english",
            "duration": 3.0,
            "text": "hello world",
            "words": [{"word": "hello", "start": 0.25, "end": 0.75}],
            "segments": [{"id": 0, "start": 0.25, "end": 3.0, "text": "hello world"}]
        }))
    } else {
        Json(json!({"text": "fixture transcript"}))
    }
}

async fn start_hosted_fixture() -> (String, Arc<Mutex<Vec<String>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = HostedFixture {
        requests: requests.clone(),
    };
    let app = Router::new()
        .route("/v1/audio/transcriptions", post(hosted_handler))
        .route("/v1/audio/translations", post(hosted_handler))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), requests)
}

#[tokio::test]
async fn media_tools_are_hidden_by_default_and_enabled_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    let default_names: Vec<String> = registry
        .definitions()
        .into_iter()
        .map(|definition| definition.name)
        .collect();
    for hidden in ["audio", "video", "transcribe"] {
        assert!(
            !default_names.iter().any(|name| name == hidden),
            "{hidden} must not be advertised while tools.media.enabled is false"
        );
    }
    let denied = registry
        .execute(
            &call(
                "media-1",
                "audio",
                json!({"action": "info", "path": "x.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(denied.is_error);
    assert!(
        denied.content.contains("denied by policy"),
        "{}",
        denied.content
    );

    let bins = require_media().await;
    registry.configure_media(&enabled_media(&bins));
    let definitions = registry.definitions();
    let names: Vec<&str> = definitions.iter().map(|d| d.name.as_str()).collect();
    for expected in ["audio", "video", "transcribe"] {
        assert!(
            names.contains(&expected),
            "{expected} must be listed once enabled"
        );
    }
    let audio = definitions.iter().find(|d| d.name == "audio").unwrap();
    assert!(audio.description.contains("ffmpeg") && audio.description.contains("ffprobe"));
    let transcribe = definitions.iter().find(|d| d.name == "transcribe").unwrap();
    assert!(transcribe.description.contains("OPENAI_API_KEY"));
    assert!(transcribe.description.contains("whisper.cpp"));
}

#[tokio::test]
async fn audio_tool_runs_real_ffmpeg_operations_and_enforces_workspace_scope() {
    let bins = require_media().await;
    let dir = tempfile::tempdir().unwrap();
    let tone = dir.path().join("tone.wav");
    generate_tone(&bins, &tone, 3.0).await;

    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    registry.configure_media(&enabled_media(&bins));

    let info = registry
        .execute(
            &call("a1", "audio", json!({"action": "info", "path": "tone.wav"})),
            &mut session("s"),
        )
        .await
        .unwrap();
    let info = parse_result(&info);
    assert!(
        (info["duration_secs"].as_f64().unwrap() - 3.0).abs() < 0.3,
        "{info}"
    );
    assert_eq!(info["sample_rate_hz"], 44100);
    assert_eq!(info["channels"], 2);

    let convert = registry
        .execute(
            &call(
                "a2",
                "audio",
                json!({
                    "action": "convert",
                    "path": "tone.wav",
                    "output": "out/whisper.wav",
                    "normalize": true,
                    "remove_silence": true,
                    "sample_rate": 16000,
                    "channels": 1
                }),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let converted = parse_result(&convert);
    assert_eq!(converted["format"], "wav");
    assert!(dir.path().join("out/whisper.wav").exists());

    let converted_info = registry
        .execute(
            &call(
                "a3",
                "audio",
                json!({"action": "info", "path": "out/whisper.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let converted_info = parse_result(&converted_info);
    assert_eq!(converted_info["sample_rate_hz"], 16000);
    assert_eq!(converted_info["channels"], 1);
    assert_eq!(converted_info["whisper_optimal"], true);

    // Workspace access mode: inputs outside the workspace and outputs that
    // escape it are rejected before any subprocess runs.
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("secret.wav");
    std::fs::write(&outside, b"RIFF\x24\x00\x00\x00WAVEfmt ").unwrap();
    registry.configure(
        &AgentConfig {
            access: AgentAccess::Workspace,
            ..Default::default()
        },
        false,
    );
    let escape_input = registry
        .execute(
            &call(
                "a4",
                "audio",
                json!({"action": "info", "path": outside.to_string_lossy()}),
            ),
            &mut session("s"),
        )
        .await;
    let error = escape_input.expect_err("outside input must be rejected");
    assert!(
        error
            .to_string()
            .contains("outside the configured workspace"),
        "{error}"
    );

    let escape_output = registry
        .execute(
            &call(
                "a5",
                "audio",
                json!({"action": "convert", "path": "tone.wav", "output": "../escape.wav"}),
            ),
            &mut session("s"),
        )
        .await;
    let error = escape_output.expect_err("escaping output must be rejected");
    assert!(
        error
            .to_string()
            .contains("outside the configured workspace"),
        "{error}"
    );
    assert!(!outside_dir.path().join("escape.wav").exists());
}

#[tokio::test]
async fn missing_ffmpeg_reports_actionable_prerequisite_error() {
    let dir = tempfile::tempdir().unwrap();
    let tone = dir.path().join("tone.wav");
    std::fs::write(&tone, b"RIFF\x24\x00\x00\x00WAVEfmt ").unwrap();
    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    registry.configure_media(&MediaToolsConfig {
        enabled: true,
        ffmpeg_path: "definitely-missing-ffmpeg-binary-xyz".into(),
        ffprobe_path: "definitely-missing-ffprobe-binary-xyz".into(),
        ..Default::default()
    });

    let info = registry
        .execute(
            &call("m1", "audio", json!({"action": "info", "path": "tone.wav"})),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(info.is_error, "{}", info.content);
    assert!(
        info.content.contains("ffprobe prerequisite failed"),
        "{}",
        info.content
    );
    assert!(
        info.content.contains("tools.media.ffprobe_path"),
        "{}",
        info.content
    );

    let convert = registry
        .execute(
            &call(
                "m2",
                "audio",
                json!({"action": "convert", "path": "tone.wav", "output": "out.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(convert.is_error, "{}", convert.content);
    assert!(
        convert.content.contains("FFmpeg prerequisite failed"),
        "{}",
        convert.content
    );
    assert!(!dir.path().join("out.wav").exists());
}

#[tokio::test]
async fn video_tool_info_frames_and_summary_on_real_files() {
    let bins = require_media().await;
    let dir = tempfile::tempdir().unwrap();
    let av = dir.path().join("av.mp4");
    generate_av(&bins, &av, 4.0, true).await;
    let silent = dir.path().join("silent.mp4");
    generate_av(&bins, &silent, 4.0, false).await;

    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    registry.configure_media(&enabled_media(&bins));

    let info = registry
        .execute(
            &call("v1", "video", json!({"action": "info", "path": "av.mp4"})),
            &mut session("s"),
        )
        .await
        .unwrap();
    let info = parse_result(&info);
    assert_eq!(info["has_audio"], true);
    assert_eq!(info["width"], 320);
    assert_eq!(info["height"], 240);
    assert!(
        (info["duration_secs"].as_f64().unwrap() - 4.0).abs() < 0.4,
        "{info}"
    );

    let frames = registry
        .execute(
            &call(
                "v2",
                "video",
                json!({
                    "action": "extract_frames",
                    "path": "av.mp4",
                    "output_dir": "frames",
                    "num_frames": 2,
                    "output_width": 160
                }),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let frames = parse_result(&frames);
    assert_eq!(frames["count"], 2);
    let frame_paths = frames["frames"].as_array().unwrap();
    assert_eq!(frame_paths.len(), 2);
    let frames_root = dir.path().join("frames").canonicalize().unwrap();
    for frame in frame_paths {
        let path = Path::new(frame.as_str().unwrap());
        assert!(path.exists(), "{path:?}");
        assert!(std::fs::metadata(path).unwrap().len() > 0);
        assert!(
            path.starts_with(&frames_root),
            "{path:?} not under {frames_root:?}"
        );
    }

    let summary = registry
        .execute(
            &call(
                "v3",
                "video",
                json!({
                    "action": "summary",
                    "path": "av.mp4",
                    "output": "summary.mp4",
                    "target_duration_secs": 1.0
                }),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    parse_result(&summary);
    let summary_info = registry
        .execute(
            &call(
                "v4",
                "video",
                json!({"action": "info", "path": "summary.mp4"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let summary_info = parse_result(&summary_info);
    assert_eq!(summary_info["has_audio"], true);
    let video_duration = summary_info["video_duration_secs"].as_f64().unwrap();
    let audio_duration = summary_info["audio_duration_secs"].as_f64().unwrap();
    assert!((video_duration - 1.0).abs() <= 0.25, "{summary_info}");
    assert!(
        (video_duration - audio_duration).abs() <= 0.2,
        "audio and video must stay in sync: {summary_info}"
    );

    let silent_summary = registry
        .execute(
            &call(
                "v5",
                "video",
                json!({
                    "action": "summary",
                    "path": "silent.mp4",
                    "output": "silent-summary.mp4",
                    "target_duration_secs": 0.5
                }),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    parse_result(&silent_summary);
    let silent_info = registry
        .execute(
            &call(
                "v6",
                "video",
                json!({"action": "info", "path": "silent-summary.mp4"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let silent_info = parse_result(&silent_info);
    assert_eq!(silent_info["has_audio"], false);
    assert!(
        (silent_info["video_duration_secs"].as_f64().unwrap() - 0.5).abs() <= 0.25,
        "{silent_info}"
    );
}

#[tokio::test]
async fn transcribe_tool_hosted_backend_against_local_fixture() {
    let bins = require_media().await;
    let dir = tempfile::tempdir().unwrap();
    let tone = dir.path().join("tone.wav");
    generate_tone(&bins, &tone, 1.0).await;
    let (base_url, requests) = start_hosted_fixture().await;

    let env_name = format!("WASEEMOS_TEST_TRANSCRIBE_KEY_{}", std::process::id());
    std::env::set_var(&env_name, "fixture-api-key");

    let mut media = enabled_media(&bins);
    media.transcription = TranscriptionToolsConfig {
        backend: MediaTranscriptionBackend::Hosted,
        api_key_env: env_name.clone(),
        base_url: base_url.clone(),
        model: "gpt-4o-transcribe".into(),
        ..Default::default()
    };
    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    registry.configure_media(&media);

    let plain = registry
        .execute(
            &call(
                "t1",
                "transcribe",
                json!({"action": "transcribe", "path": "tone.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let plain = parse_result(&plain);
    assert_eq!(plain["text"], "fixture transcript");
    assert_eq!(plain["backend"], "hosted");
    assert_eq!(plain["model"], "gpt-4o-transcribe");
    assert_eq!(plain["word_timestamps"], false);

    let detailed = registry
        .execute(
            &call(
                "t2",
                "transcribe",
                json!({"action": "transcribe", "path": "tone.wav", "detailed": true}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let detailed = parse_result(&detailed);
    assert_eq!(detailed["text"], "hello world");
    assert_eq!(detailed["word_timestamps"], true);
    assert_eq!(detailed["words"][0]["word"], "hello");
    assert_eq!(detailed["words"][0]["start"], 0.25);
    assert_eq!(detailed["words"][0]["end"], 0.75);

    let recorded = requests.lock().unwrap().clone();
    assert!(recorded.len() >= 2);
    assert!(recorded[0].contains("gpt-4o-transcribe"), "{}", recorded[0]);
    assert!(recorded[0]
        .to_ascii_lowercase()
        .contains("content-type: audio/wav"));
    assert!(recorded[1].contains("timestamp_granularities[]"));
    assert!(!recorded[0].contains("timestamp_granularities"));

    // Missing API key environment variable -> explicit actionable error.
    media.transcription.api_key_env = "WASEEMOS_DEFINITELY_MISSING_KEY_ENV".into();
    registry.configure_media(&media);
    let missing = registry
        .execute(
            &call(
                "t3",
                "transcribe",
                json!({"action": "transcribe", "path": "tone.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(missing.is_error, "{}", missing.content);
    assert!(
        missing
            .content
            .contains("WASEEMOS_DEFINITELY_MISSING_KEY_ENV"),
        "{}",
        missing.content
    );
    assert!(missing.content.contains("not set"), "{}", missing.content);
    std::env::remove_var(&env_name);
}

#[tokio::test]
async fn transcribe_tool_local_backend_runs_configured_whisper() {
    let bins = require_media().await;
    let dir = tempfile::tempdir().unwrap();
    let tone = dir.path().join("tone.wav");
    generate_tone(&bins, &tone, 1.0).await;
    let model = dir.path().join("ggml-tiny.bin");
    std::fs::write(&model, b"real-model-placeholder").unwrap();
    let script = write_whisper_fixture(dir.path());

    let mut media = enabled_media(&bins);
    media.transcription = TranscriptionToolsConfig {
        backend: MediaTranscriptionBackend::Local,
        local_executable: script.to_string_lossy().into_owned(),
        local_model_path: model.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    registry.configure_media(&media);

    let result = registry
        .execute(
            &call(
                "l1",
                "transcribe",
                json!({"action": "transcribe", "path": "tone.wav", "language": "en"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    let parsed = parse_result(&result);
    assert_eq!(parsed["text"], "hello from local whisper");
    assert_eq!(parsed["backend"], "local");
    assert_eq!(parsed["word_timestamps"], false);

    let detailed = registry
        .execute(
            &call(
                "l2",
                "transcribe",
                json!({"action": "transcribe", "path": "tone.wav", "detailed": true}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(detailed.is_error);
    assert!(
        detailed.content.contains("hosted backend"),
        "{}",
        detailed.content
    );

    let translate = registry
        .execute(
            &call(
                "l3",
                "transcribe",
                json!({"action": "translate", "path": "tone.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(translate.is_error);
    assert!(
        translate.content.contains("hosted backend"),
        "{}",
        translate.content
    );

    media.transcription.local_model_path = dir
        .path()
        .join("missing-model.bin")
        .to_string_lossy()
        .into_owned();
    registry.configure_media(&media);
    let missing_model = registry
        .execute(
            &call(
                "l4",
                "transcribe",
                json!({"action": "transcribe", "path": "tone.wav"}),
            ),
            &mut session("s"),
        )
        .await
        .unwrap();
    assert!(missing_model.is_error);
    assert!(
        missing_model.content.contains("not readable"),
        "{}",
        missing_model.content
    );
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
async fn end_to_end_agent_run_executes_audio_tool_on_real_workspace_file() {
    let bins = require_media().await;
    let dir = tempfile::tempdir().unwrap();
    let tone = dir.path().join("tone.wav");
    generate_tone(&bins, &tone, 2.0).await;

    let mut registry = ToolRegistry::for_workspace(dir.path(), false).unwrap();
    registry.configure_media(&enabled_media(&bins));

    let script = vec![
        vec![
            StreamChunk::ToolCall(call(
                "audio-info-1",
                "audio",
                json!({"action": "info", "path": "tone.wav"}),
            )),
            StreamChunk::Done,
        ],
        vec![
            StreamChunk::TextDelta("Audio inspected with real ffprobe".into()),
            StreamChunk::Done,
        ],
    ];
    let mut runner = AgentRunner::new(
        Box::new(Script(Mutex::new(VecDeque::from(script)))),
        registry,
        session("media-e2e"),
    );
    let (tx, _rx) = tokio::sync::mpsc::channel(32);
    runner
        .run("Inspect audio", "Use the audio tool on tone.wav", tx)
        .await
        .unwrap();

    let history = serde_json::to_value(&runner.session().messages).unwrap();
    let tool_results: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(tool_results.len(), 1);
    let content = tool_results[0]["content"][0]["content"].as_str().unwrap();
    assert_eq!(
        tool_results[0]["content"][0]["is_error"], false,
        "{content}"
    );
    let parsed: Value = serde_json::from_str(content).unwrap();
    assert_eq!(parsed["sample_rate_hz"], 44100);
    assert!(
        (parsed["duration_secs"].as_f64().unwrap() - 2.0).abs() < 0.3,
        "{parsed}"
    );
    assert!(history
        .to_string()
        .contains("Audio inspected with real ffprobe"));
}
