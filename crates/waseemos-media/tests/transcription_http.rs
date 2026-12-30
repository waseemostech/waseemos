//! Hosted transcription tests against a real local HTTP server fixture that
//! records raw multipart bodies (`W-P1-07`).
//!
//! The fixture inspects the multipart fields the client actually sends and
//! returns realistic `json` / `verbose_json` / error responses. Nothing here
//! simulates the transcription itself — the assertions are about the exact
//! wire contract (filename, MIME type, model string, granularity fields and
//! honest handling of missing word timestamps).

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use std::sync::{Arc, Mutex};
use waseemos_media::{
    LocalTranscription, OpenAiTranscriptionModel, TranscriptionError, TranscriptionService,
    WhisperConfig,
};

#[derive(Debug, Clone)]
struct Recorded {
    path: String,
    authorization: Option<String>,
    body: String,
}

#[derive(Clone)]
struct Fixture {
    recorded: Arc<Mutex<Vec<Recorded>>>,
    status: StatusCode,
    error_body: Option<String>,
}

async fn record(
    State(state): State<Fixture>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body_text = String::from_utf8_lossy(&body).to_string();
    state.recorded.lock().unwrap().push(Recorded {
        path: uri.path().to_string(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string),
        body: body_text.clone(),
    });
    if !state.status.is_success() {
        return (state.status, state.error_body.clone().unwrap_or_default()).into_response();
    }
    if uri.path().ends_with("/audio/translations") {
        return Json(serde_json::json!({"text": "translated text"})).into_response();
    }
    let lower = body_text.to_ascii_lowercase();
    if lower.contains("verbose_json") {
        if lower.contains("gpt-4o-mini-transcribe") {
            // Realistic verbose_json that omits `words` even though word
            // granularity was requested: the client must report None rather
            // than fabricate timings.
            return Json(serde_json::json!({
                "task": "transcribe",
                "language": "english",
                "duration": 3.2,
                "text": "hello there",
                "segments": [
                    {"id": 0, "start": 0.0, "end": 1.6, "text": "hello"},
                    {"id": 1, "start": 1.6, "end": 3.2, "text": " there"}
                ]
            }))
            .into_response();
        }
        return Json(serde_json::json!({
            "task": "transcribe",
            "language": "english",
            "duration": 1.2,
            "text": "hello world",
            "words": [
                {"word": "hello", "start": 0.25, "end": 0.75},
                {"word": "world", "start": 0.8, "end": 1.2, "confidence": 0.91}
            ],
            "segments": [
                {"id": 0, "start": 0.25, "end": 1.2, "text": "hello world", "tokens": [1, 2]}
            ]
        }))
        .into_response();
    }
    Json(serde_json::json!({"text": "plain transcript"})).into_response()
}

async fn start_fixture(
    status: StatusCode,
    error_body: Option<String>,
) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let state = Fixture {
        recorded: recorded.clone(),
        status,
        error_body,
    };
    let app = Router::new()
        .route("/v1/audio/transcriptions", post(record))
        .route("/v1/audio/translations", post(record))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), recorded)
}

fn wav_bytes() -> Vec<u8> {
    // Minimal RIFF/WAVE header plus a little payload; enough for real format
    // detection (RIFF....WAVE magic) and upload.
    let mut bytes = b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec();
    bytes.extend_from_slice(&[0u8; 64]);
    bytes
}

fn mp3_bytes() -> Vec<u8> {
    let mut bytes = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
    bytes.extend_from_slice(&[0u8; 64]);
    bytes
}

fn contains_field(lower_body: &str, name: &str, value: &str) -> bool {
    let needle = format!(
        "name=\"{}\"\r\n\r\n{}",
        name.to_ascii_lowercase(),
        value.to_ascii_lowercase()
    );
    lower_body.contains(&needle)
}

#[tokio::test]
async fn hosted_transcribe_uses_real_wav_mime_and_exact_model() {
    let (base_url, recorded) = start_fixture(StatusCode::OK, None).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("clip.wav");
    std::fs::write(&wav, wav_bytes()).unwrap();

    let config = WhisperConfig {
        api_key: "test-key-123".into(),
        model: OpenAiTranscriptionModel::Gpt4oTranscribe,
        base_url,
        ..Default::default()
    };
    let service = TranscriptionService::new(config).unwrap();
    let response = service.transcribe(&wav).await.unwrap();
    assert_eq!(response.text, "plain transcript");

    let requests = recorded.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.path, "/v1/audio/transcriptions");
    assert_eq!(
        request.authorization.as_deref(),
        Some("Bearer test-key-123")
    );
    let lower = request.body.to_ascii_lowercase();
    assert!(
        lower.contains("filename=\"clip.wav\""),
        "multipart filename must be clip.wav: {}",
        request.body
    );
    assert!(
        lower.contains("content-type: audio/wav"),
        "multipart Content-Type must be audio/wav (never hardcoded audio/mpeg): {}",
        request.body
    );
    assert!(
        !lower.contains("content-type: audio/mpeg"),
        "wav upload must not use audio/mpeg"
    );
    assert!(
        contains_field(&lower, "model", "gpt-4o-transcribe"),
        "model must be sent verbatim as gpt-4o-transcribe: {}",
        request.body
    );
    assert!(
        !lower.contains("whisper-1"),
        "selected model must never collapse to whisper-1"
    );
    assert!(
        !lower.contains("timestamp_granularities"),
        "plain transcribe must not request timestamp granularities"
    );
}

#[tokio::test]
async fn mp3_upload_uses_audio_mpeg_and_original_filename() {
    let (base_url, recorded) = start_fixture(StatusCode::OK, None).await;
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("voice.mp3");
    std::fs::write(&mp3, mp3_bytes()).unwrap();
    let service = TranscriptionService::new(WhisperConfig {
        api_key: "test-key".into(),
        base_url,
        ..Default::default()
    })
    .unwrap();
    service.transcribe(&mp3).await.unwrap();
    let requests = recorded.lock().unwrap();
    let lower = requests[0].body.to_ascii_lowercase();
    assert!(
        lower.contains("filename=\"voice.mp3\""),
        "{}",
        requests[0].body
    );
    assert!(
        lower.contains("content-type: audio/mpeg"),
        "{}",
        requests[0].body
    );
    assert!(contains_field(&lower, "model", "whisper-1"));
}

#[tokio::test]
async fn detailed_requests_segment_and_word_granularities_and_returns_words_verbatim() {
    let (base_url, recorded) = start_fixture(StatusCode::OK, None).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("clip.wav");
    std::fs::write(&wav, wav_bytes()).unwrap();
    let service = TranscriptionService::new(WhisperConfig {
        api_key: "test-key".into(),
        model: OpenAiTranscriptionModel::Gpt4oTranscribe,
        base_url,
        ..Default::default()
    })
    .unwrap();

    let response = service.transcribe_detailed(&wav).await.unwrap();
    assert_eq!(response.text, "hello world");
    assert!(response.has_word_timestamps());
    let words = response.words.as_ref().unwrap();
    assert_eq!(words.len(), 2);
    assert_eq!(words[0].word, "hello");
    assert_eq!(words[0].start, 0.25);
    assert_eq!(words[0].end, 0.75);
    assert_eq!(words[1].word, "world");
    assert_eq!(words[1].start, 0.8);
    assert_eq!(words[1].end, 1.2);
    assert_eq!(words[1].confidence, Some(0.91));
    let segments = response.segments.as_ref().unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].text, "hello world");

    let requests = recorded.lock().unwrap();
    let lower = requests[0].body.to_ascii_lowercase();
    assert!(
        contains_field(&lower, "response_format", "verbose_json"),
        "{}",
        requests[0].body
    );
    assert_eq!(
        lower.matches("name=\"timestamp_granularities[]\"").count(),
        2,
        "both segment and word granularities must be sent as repeated fields: {}",
        requests[0].body
    );
    assert!(
        contains_field(&lower, "timestamp_granularities[]", "segment"),
        "{}",
        requests[0].body
    );
    assert!(
        contains_field(&lower, "timestamp_granularities[]", "word"),
        "{}",
        requests[0].body
    );
    assert!(contains_field(&lower, "model", "gpt-4o-transcribe"));
}

#[tokio::test]
async fn detailed_response_without_words_reports_none_without_synthesis() {
    let (base_url, recorded) = start_fixture(StatusCode::OK, None).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("clip.wav");
    std::fs::write(&wav, wav_bytes()).unwrap();
    let service = TranscriptionService::new(WhisperConfig {
        api_key: "test-key".into(),
        model: OpenAiTranscriptionModel::Gpt4oMiniTranscribe,
        base_url,
        ..Default::default()
    })
    .unwrap();
    let response = service.transcribe_detailed(&wav).await.unwrap();
    assert_eq!(response.text, "hello there");
    assert!(
        response.words.is_none(),
        "missing API words must stay None, never be synthesized"
    );
    assert!(!response.has_word_timestamps());
    assert_eq!(response.segments.as_ref().unwrap().len(), 2);
    let requests = recorded.lock().unwrap();
    let lower = requests[0].body.to_ascii_lowercase();
    assert!(contains_field(&lower, "model", "gpt-4o-mini-transcribe"));
}

#[tokio::test]
async fn translate_posts_to_translations_endpoint_with_exact_model_and_mime() {
    let (base_url, recorded) = start_fixture(StatusCode::OK, None).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("clip.wav");
    std::fs::write(&wav, wav_bytes()).unwrap();
    let service = TranscriptionService::new(WhisperConfig {
        api_key: "test-key".into(),
        model: OpenAiTranscriptionModel::Gpt4oMiniTranscribe,
        base_url,
        ..Default::default()
    })
    .unwrap();
    let response = service.translate(&wav).await.unwrap();
    assert_eq!(response.text, "translated text");
    let requests = recorded.lock().unwrap();
    assert_eq!(requests[0].path, "/v1/audio/translations");
    let lower = requests[0].body.to_ascii_lowercase();
    assert!(contains_field(&lower, "model", "gpt-4o-mini-transcribe"));
    assert!(lower.contains("content-type: audio/wav"));
    assert!(lower.contains("filename=\"clip.wav\""));
}

#[tokio::test]
async fn api_error_includes_status_and_bounded_body() {
    let big_error = format!("denied-marker {}", "X".repeat(8000));
    let (base_url, _recorded) = start_fixture(StatusCode::UNAUTHORIZED, Some(big_error)).await;
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("clip.wav");
    std::fs::write(&wav, wav_bytes()).unwrap();
    let service = TranscriptionService::new(WhisperConfig {
        api_key: "test-key".into(),
        base_url,
        ..Default::default()
    })
    .unwrap();
    let error = service.transcribe(&wav).await.unwrap_err();
    assert!(matches!(error, TranscriptionError::Api(_)), "{error}");
    let text = error.to_string();
    assert!(text.contains("401"), "{text}");
    assert!(text.contains("denied-marker"), "{text}");
    assert!(
        text.len() < 5000,
        "error body must be bounded (got {} bytes)",
        text.len()
    );
}

#[tokio::test]
async fn config_validation_rejects_missing_key_and_bad_timeouts() {
    let config = WhisperConfig {
        api_key: String::new(),
        ..Default::default()
    };
    assert!(matches!(
        TranscriptionService::new(config),
        Err(TranscriptionError::NoApiKey)
    ));
    let config = WhisperConfig {
        api_key: "k".into(),
        request_timeout_secs: 0,
        ..Default::default()
    };
    assert!(matches!(
        TranscriptionService::new(config),
        Err(TranscriptionError::InvalidConfig(_))
    ));
}

fn write_whisper_script(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    let path = dir.join("fake-whisper.cmd");
    #[cfg(windows)]
    std::fs::write(&path, body).unwrap();
    // Write the Unix helper through a temporary file and rename it into place.
    // Executing a script that was just closed after writing can fail on Linux
    // with ETXTBSY ("Text file busy") while the inode's write count drains.
    #[cfg(unix)]
    let path = {
        use std::os::unix::fs::PermissionsExt;
        let staging = dir.join(".fake-whisper.sh.staging");
        let mut file = std::fs::File::create(&staging).unwrap();
        std::io::Write::write_all(&mut file, body.as_bytes()).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let mut permissions = std::fs::metadata(&staging).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&staging, permissions).unwrap();
        let path = dir.join("fake-whisper.sh");
        std::fs::rename(&staging, &path).unwrap();
        path
    };
    path
}

#[tokio::test]
async fn local_transcription_reads_real_output_file_and_passes_no_timestamps_flag() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let script = write_whisper_script(
        dir.path(),
        "@echo off\r\nsetlocal\r\necho %* > \"%~dp0args.txt\"\r\n>\"%~7.txt\" echo hello from local whisper\r\n",
    );
    #[cfg(unix)]
    let script = write_whisper_script(
        dir.path(),
        "#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\necho \"$*\" > \"$DIR/args.txt\"\nPREFIX=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -of) PREFIX=\"$2\"; shift 2 ;;\n    *) shift ;;\n  esac\ndone\nprintf 'hello from local whisper\\n' > \"$PREFIX.txt\"\n",
    );

    let model = dir.path().join("ggml-tiny.bin");
    std::fs::write(&model, b"real-model-bytes-placeholder").unwrap();
    let audio = dir.path().join("speech.wav");
    std::fs::write(&audio, wav_bytes()).unwrap();

    let local = LocalTranscription::new(script.to_string_lossy(), &model, 30).unwrap();
    let text = local.transcribe(&audio, Some("en")).await.unwrap();
    assert_eq!(text, "hello from local whisper");

    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    assert!(args.contains("-m"), "{args}");
    assert!(
        args.contains(&model.to_string_lossy().to_string()),
        "{args}"
    );
    assert!(args.contains("-f"), "{args}");
    assert!(
        args.contains(&audio.to_string_lossy().to_string()),
        "{args}"
    );
    assert!(args.contains("-otxt"), "{args}");
    assert!(
        args.contains("-nt"),
        "plain text output must disable timestamps: {args}"
    );
    assert!(args.contains("-l en"), "{args}");
}

#[tokio::test]
async fn local_transcription_failure_surfaces_stderr() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let script = write_whisper_script(
        dir.path(),
        "@echo off\r\necho local-whisper-marker-failure 1>&2\r\nexit /B 1\r\n",
    );
    #[cfg(unix)]
    let script = write_whisper_script(
        dir.path(),
        "#!/bin/sh\necho local-whisper-marker-failure >&2\nexit 1\n",
    );
    let model = dir.path().join("ggml-tiny.bin");
    std::fs::write(&model, b"weights").unwrap();
    let audio = dir.path().join("speech.wav");
    std::fs::write(&audio, wav_bytes()).unwrap();
    let local = LocalTranscription::new(script.to_string_lossy(), &model, 30).unwrap();
    let error = local.transcribe(&audio, None).await.unwrap_err();
    assert!(
        error.to_string().contains("local-whisper-marker-failure"),
        "{error}"
    );
}

#[tokio::test]
async fn local_transcription_timeout_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let script = write_whisper_script(
        dir.path(),
        "@echo off\r\npowershell -NoProfile -Command \"Start-Sleep -Seconds 60\"\r\n",
    );
    #[cfg(unix)]
    let script = write_whisper_script(dir.path(), "#!/bin/sh\nsleep 60\n");
    let model = dir.path().join("ggml-tiny.bin");
    std::fs::write(&model, b"weights").unwrap();
    let audio = dir.path().join("speech.wav");
    std::fs::write(&audio, wav_bytes()).unwrap();
    let local = LocalTranscription::new(script.to_string_lossy(), &model, 2).unwrap();
    let started = std::time::Instant::now();
    let error = local.transcribe(&audio, None).await.unwrap_err();
    assert!(matches!(error, TranscriptionError::Timeout(2)), "{error}");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
}
