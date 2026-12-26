//! Speech-to-text via the hosted OpenAI-compatible transcription API or a
//! local `whisper.cpp` executable.
//!
//! Honesty rules implemented here (`W-P1-07`):
//! - The hosted model string is sent **verbatim**; there is no silent collapse
//!   of every variant to `whisper-1`.
//! - Multipart filename and `Content-Type` are derived from the real input
//!   format (extension + magic bytes), never hardcoded to `audio/mpeg`.
//! - Word timestamps are returned exactly as the API reports them. When the API
//!   omits `words`, the field is `None`; timings are never synthesized.
//! - The HTTP client always has connect and total timeouts and bounded response
//!   bodies.
//! - Local transcription validates the model file on disk and reads the real
//!   output file produced by `whisper.cpp`.

use crate::process::{run_with_timeout, ProcessError};
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

/// Maximum bytes accepted from a transcription API response body.
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum bytes of an API error body included in an error message.
pub const MAX_ERROR_BODY_BYTES: usize = 4 * 1024;
/// Default connect timeout for hosted transcription requests (seconds).
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;
/// Default total request timeout for hosted transcription requests (seconds).
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 300;
/// Maximum supported timeout value (seconds).
pub const MAX_TIMEOUT_SECS: u64 = 3600;

/// Transcription errors.
#[derive(Error, Debug)]
pub enum TranscriptionError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("API error: {0}")]
    Api(String),

    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("No API key configured")]
    NoApiKey,

    #[error("Invalid audio format: {0}")]
    InvalidFormat(String),

    #[error("Invalid transcription configuration: {0}")]
    InvalidConfig(String),

    #[error("Transcription command timed out after {0}s and was killed")]
    Timeout(u64),
}

impl From<ProcessError> for TranscriptionError {
    fn from(error: ProcessError) -> Self {
        match error {
            ProcessError::Timeout { timeout_secs, .. } => Self::Timeout(timeout_secs),
            other => Self::Api(format!("local whisper failed: {other}")),
        }
    }
}

/// Models accepted by the hosted OpenAI transcription endpoint.
///
/// The API model string is sent verbatim — selecting `Gpt4oTranscribe` sends
/// `"gpt-4o-transcribe"`, never a substituted `"whisper-1"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenAiTranscriptionModel {
    /// Original hosted Whisper model (`whisper-1`).
    #[serde(rename = "whisper-1")]
    Whisper1,
    /// `gpt-4o-transcribe` hosted transcription model.
    #[serde(rename = "gpt-4o-transcribe")]
    Gpt4oTranscribe,
    /// `gpt-4o-mini-transcribe` hosted transcription model.
    #[serde(rename = "gpt-4o-mini-transcribe")]
    Gpt4oMiniTranscribe,
}

impl OpenAiTranscriptionModel {
    /// Exact model identifier sent in the multipart `model` field.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Whisper1 => "whisper-1",
            Self::Gpt4oTranscribe => "gpt-4o-transcribe",
            Self::Gpt4oMiniTranscribe => "gpt-4o-mini-transcribe",
        }
    }

    /// Parse an exact API model string.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "whisper-1" => Some(Self::Whisper1),
            "gpt-4o-transcribe" => Some(Self::Gpt4oTranscribe),
            "gpt-4o-mini-transcribe" => Some(Self::Gpt4oMiniTranscribe),
            _ => None,
        }
    }

    /// All supported model strings.
    pub fn all() -> &'static [&'static str] {
        &["whisper-1", "gpt-4o-transcribe", "gpt-4o-mini-transcribe"]
    }
}

/// Hosted transcription API configuration.
#[derive(Debug, Clone)]
pub struct WhisperConfig {
    /// API key used as `Authorization: Bearer <key>`.
    pub api_key: String,
    /// Hosted model sent verbatim.
    pub model: OpenAiTranscriptionModel,
    /// Language code (ISO-639-1, e.g., "en", "es").
    pub language: Option<String>,
    /// Prompt to guide transcription.
    pub prompt: Option<String>,
    /// Response format.
    pub response_format: ResponseFormat,
    /// Temperature (`0.0..=1.0`).
    pub temperature: f32,
    /// API base URL (default `https://api.openai.com/v1`).
    pub base_url: String,
    /// TCP/TLS connect timeout in seconds (`1..=3600`).
    pub connect_timeout_secs: u64,
    /// Total request timeout in seconds (`1..=3600`).
    pub request_timeout_secs: u64,
}

impl Default for WhisperConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: OpenAiTranscriptionModel::Whisper1,
            language: None,
            prompt: None,
            response_format: ResponseFormat::Json,
            temperature: 0.0,
            base_url: "https://api.openai.com/v1".to_string(),
            connect_timeout_secs: DEFAULT_CONNECT_TIMEOUT_SECS,
            request_timeout_secs: DEFAULT_REQUEST_TIMEOUT_SECS,
        }
    }
}

impl WhisperConfig {
    /// Create config from environment variable.
    pub fn from_env() -> Result<Self, TranscriptionError> {
        let api_key = std::env::var("OPENAI_API_KEY").map_err(|_| TranscriptionError::NoApiKey)?;

        Ok(Self {
            api_key,
            ..Default::default()
        })
    }

    /// Validate configuration before building the HTTP client.
    pub fn validate(&self) -> Result<(), TranscriptionError> {
        if self.api_key.trim().is_empty() {
            return Err(TranscriptionError::NoApiKey);
        }
        if !self.temperature.is_finite() || !(0.0..=1.0).contains(&self.temperature) {
            return Err(TranscriptionError::InvalidConfig(format!(
                "temperature must be between 0.0 and 1.0 (got {})",
                self.temperature
            )));
        }
        if !(1..=MAX_TIMEOUT_SECS).contains(&self.connect_timeout_secs) {
            return Err(TranscriptionError::InvalidConfig(format!(
                "connect_timeout_secs must be between 1 and {MAX_TIMEOUT_SECS}"
            )));
        }
        if !(1..=MAX_TIMEOUT_SECS).contains(&self.request_timeout_secs) {
            return Err(TranscriptionError::InvalidConfig(format!(
                "request_timeout_secs must be between 1 and {MAX_TIMEOUT_SECS}"
            )));
        }
        let base = self.base_url.trim();
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(TranscriptionError::InvalidConfig(format!(
                "base_url must start with http:// or https:// (got '{base}')"
            )));
        }
        Ok(())
    }
}

/// Response format options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseFormat {
    /// JSON with text, segments, etc.
    Json,
    /// Plain text only.
    Text,
    /// SRT subtitle format.
    Srt,
    /// VTT subtitle format.
    Vtt,
    /// Verbose JSON with word-level timestamps.
    VerboseJson,
}

impl ResponseFormat {
    /// API string for this format.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "text",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::VerboseJson => "verbose_json",
        }
    }
}

/// Transcription response from the hosted API.
///
/// Every optional field uses `#[serde(default)]`: `verbose_json` responses
/// legitimately omit `words` or `segments` depending on requested
/// granularities, and a missing optional field must not break deserialization.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TranscriptionResponse {
    /// Transcribed text.
    #[serde(default)]
    pub text: String,
    /// Language detected/used.
    #[serde(default)]
    pub language: Option<String>,
    /// Duration of audio in seconds.
    #[serde(default)]
    pub duration: Option<f64>,
    /// Word-level timings exactly as reported by the API (never synthesized).
    #[serde(default)]
    pub words: Option<Vec<WordSegment>>,
    /// Full segments.
    #[serde(default)]
    pub segments: Option<Vec<Segment>>,
}

impl TranscriptionResponse {
    /// Whether the API actually returned word-level timestamps.
    pub fn has_word_timestamps(&self) -> bool {
        self.words
            .as_ref()
            .map(|words| !words.is_empty())
            .unwrap_or(false)
    }
}

/// A word segment with timing exactly as returned by the API.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WordSegment {
    #[serde(default)]
    pub word: String,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
    #[serde(default)]
    pub confidence: Option<f64>,
}

/// A full segment with timing and metadata.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Segment {
    #[serde(default)]
    pub id: Option<i32>,
    #[serde(default)]
    pub seek: Option<i32>,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tokens: Vec<i32>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default, rename = "avg_logprob")]
    pub avg_logprob: Option<f64>,
    #[serde(default, rename = "compression_ratio")]
    pub compression_ratio: Option<f64>,
    #[serde(default, rename = "no_speech_prob")]
    pub no_speech_prob: Option<f64>,
}

/// Canonical audio kinds accepted for upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadKind {
    Wav,
    Mp3,
    Flac,
    Ogg,
    Webm,
    M4a,
}

impl UploadKind {
    /// Canonical file extension used in the multipart filename.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::Webm => "webm",
            Self::M4a => "m4a",
        }
    }

    /// MIME type sent as the multipart `Content-Type`.
    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Wav => "audio/wav",
            Self::Mp3 => "audio/mpeg",
            Self::Flac => "audio/flac",
            Self::Ogg => "audio/ogg",
            Self::Webm => "audio/webm",
            Self::M4a => "audio/mp4",
        }
    }

    fn from_extension(ext: &str) -> Option<Self> {
        match ext {
            "wav" => Some(Self::Wav),
            "mp3" | "mpga" | "mpeg" => Some(Self::Mp3),
            "flac" => Some(Self::Flac),
            "ogg" | "oga" | "opus" => Some(Self::Ogg),
            "webm" => Some(Self::Webm),
            "m4a" | "m4b" | "mp4" => Some(Self::M4a),
            _ => None,
        }
    }
}

/// Detected upload format: multipart filename + MIME type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadFormat {
    /// Filename sent in the multipart `file` part (extension matches content).
    pub filename: String,
    /// MIME type sent in the multipart `file` part.
    pub mime_type: &'static str,
    /// Canonical audio kind.
    pub kind: UploadKind,
}

/// Sniff common audio container/codec signatures from the first bytes.
pub fn sniff_audio_kind(bytes: &[u8]) -> Option<UploadKind> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Some(UploadKind::Wav);
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"fLaC" {
        return Some(UploadKind::Flac);
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        return Some(UploadKind::Ogg);
    }
    if bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Some(UploadKind::Webm);
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some(UploadKind::M4a);
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"ID3" {
        return Some(UploadKind::Mp3);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        return Some(UploadKind::Mp3);
    }
    None
}

/// Determine multipart filename and MIME type from the path extension and the
/// file's magic bytes.
///
/// The extension and sniffed content must agree when both are recognizable; a
/// `.wav` file whose bytes are actually an MP3 is rejected instead of being
/// uploaded with a misleading type.
pub fn detect_upload_format(path: &Path, bytes: &[u8]) -> Result<UploadFormat, TranscriptionError> {
    let original_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| TranscriptionError::InvalidFormat("audio path has no file name".into()))?
        .to_string();
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    let from_ext = ext.as_deref().and_then(UploadKind::from_extension);
    let sniffed = sniff_audio_kind(bytes);

    let kind = match (from_ext, sniffed) {
        (Some(by_ext), Some(by_content)) if by_ext != by_content => {
            return Err(TranscriptionError::InvalidFormat(format!(
                "file content looks like {} but the extension is .{}",
                by_content.extension(),
                ext.unwrap_or_default()
            )));
        }
        (Some(by_ext), _) => by_ext,
        (None, Some(by_content)) => by_content,
        (None, None) => {
            return Err(TranscriptionError::InvalidFormat(format!(
                "unsupported audio format for {} (expected wav, mp3, flac, ogg, webm, m4a or mp4)",
                path.display()
            )));
        }
    };

    let filename = match ext.as_deref() {
        Some(ext) if ext == kind.extension() => original_name,
        Some(ext) => {
            let stem = original_name
                .strip_suffix(&format!(".{ext}"))
                .unwrap_or(&original_name);
            format!("{stem}.{}", kind.extension())
        }
        None => format!("{original_name}.{}", kind.extension()),
    };

    Ok(UploadFormat {
        filename,
        mime_type: kind.mime_type(),
        kind,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestMode {
    Transcribe,
    Detailed,
    Translate,
}

/// Transcription service for the hosted OpenAI-compatible API.
#[derive(Debug, Clone)]
pub struct TranscriptionService {
    config: WhisperConfig,
    client: reqwest::Client,
}

impl TranscriptionService {
    /// Create a new transcription service with bounded timeouts.
    pub fn new(config: WhisperConfig) -> Result<Self, TranscriptionError> {
        config.validate()?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
            .timeout(Duration::from_secs(config.request_timeout_secs))
            .build()?;
        Ok(Self { config, client })
    }

    /// Create with config from environment (`OPENAI_API_KEY`).
    pub fn from_env() -> Result<Self, TranscriptionError> {
        let config = WhisperConfig::from_env()?;
        Self::new(config)
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.config.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn build_form(
        &self,
        upload: &UploadFormat,
        bytes: Vec<u8>,
        mode: RequestMode,
    ) -> Result<Form, TranscriptionError> {
        let file_part = Part::bytes(bytes)
            .file_name(upload.filename.clone())
            .mime_str(upload.mime_type)
            .map_err(|error| TranscriptionError::Api(error.to_string()))?;
        let mut form = Form::new()
            .part("file", file_part)
            .text("model", self.config.model.as_str().to_string());

        match mode {
            RequestMode::Transcribe | RequestMode::Detailed => {
                let response_format = if mode == RequestMode::Detailed {
                    ResponseFormat::VerboseJson.as_str()
                } else {
                    self.config.response_format.as_str()
                };
                form = form
                    .text("response_format", response_format.to_string())
                    .text("temperature", self.config.temperature.to_string());
                if let Some(language) = &self.config.language {
                    form = form.text("language", language.clone());
                }
                if let Some(prompt) = &self.config.prompt {
                    form = form.text("prompt", prompt.clone());
                }
                if mode == RequestMode::Detailed {
                    // Verbose JSON only returns word timings when explicitly
                    // requested; repeat the field once per granularity.
                    form = form
                        .text("timestamp_granularities[]", "segment")
                        .text("timestamp_granularities[]", "word");
                }
            }
            RequestMode::Translate => {
                form = form.text("temperature", self.config.temperature.to_string());
                if let Some(prompt) = &self.config.prompt {
                    form = form.text("prompt", prompt.clone());
                }
            }
        }
        Ok(form)
    }

    async fn send(
        &self,
        audio_path: &Path,
        mode: RequestMode,
    ) -> Result<TranscriptionResponse, TranscriptionError> {
        let bytes = tokio::fs::read(audio_path).await.map_err(|error| {
            TranscriptionError::Io(std::io::Error::new(
                error.kind(),
                format!("failed to read {}: {error}", audio_path.display()),
            ))
        })?;
        if bytes.is_empty() {
            return Err(TranscriptionError::InvalidFormat(format!(
                "audio file {} is empty",
                audio_path.display()
            )));
        }
        let upload = detect_upload_format(audio_path, &bytes)?;
        let form = self.build_form(&upload, bytes, mode)?;
        let url = match mode {
            RequestMode::Translate => self.endpoint("audio/translations"),
            _ => self.endpoint("audio/transcriptions"),
        };
        let response = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.config.api_key))
            .multipart(form)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let body_bytes = read_body_prefix(response, MAX_ERROR_BODY_BYTES).await;
            let body = String::from_utf8_lossy(&body_bytes).trim().to_string();
            return Err(TranscriptionError::Api(format!(
                "transcription API error ({status}): {body}"
            )));
        }

        let plain_text = mode != RequestMode::Detailed
            && matches!(
                self.config.response_format,
                ResponseFormat::Text | ResponseFormat::Srt | ResponseFormat::Vtt
            );
        if plain_text {
            let body = read_body_limited(response, MAX_RESPONSE_BYTES).await?;
            return Ok(TranscriptionResponse {
                text: String::from_utf8_lossy(&body).to_string(),
                language: self.config.language.clone(),
                duration: None,
                words: None,
                segments: None,
            });
        }

        let body = read_body_limited(response, MAX_RESPONSE_BYTES).await?;
        let parsed: TranscriptionResponse = serde_json::from_slice(&body)?;
        Ok(parsed)
    }

    /// Transcribe an audio file.
    pub async fn transcribe<P: AsRef<Path>>(
        &self,
        audio_path: P,
    ) -> Result<TranscriptionResponse, TranscriptionError> {
        self.send(audio_path.as_ref(), RequestMode::Transcribe)
            .await
    }

    /// Transcribe with word- and segment-level timestamps (`verbose_json`).
    ///
    /// Sends `timestamp_granularities[]=segment` and `=word`. If the API omits
    /// `words` in its response, [`TranscriptionResponse::words`] stays `None`;
    /// timings are never fabricated.
    pub async fn transcribe_detailed<P: AsRef<Path>>(
        &self,
        audio_path: P,
    ) -> Result<TranscriptionResponse, TranscriptionError> {
        self.send(audio_path.as_ref(), RequestMode::Detailed).await
    }

    /// Translate audio to English via the hosted translations endpoint.
    pub async fn translate<P: AsRef<Path>>(
        &self,
        audio_path: P,
    ) -> Result<TranscriptionResponse, TranscriptionError> {
        self.send(audio_path.as_ref(), RequestMode::Translate).await
    }

    /// Check if the API is accessible.
    pub async fn health_check(&self) -> Result<bool, TranscriptionError> {
        let response = self
            .client
            .get(self.endpoint("models"))
            .header("Authorization", format!("Bearer {}", self.config.api_key))
            .send()
            .await?;
        Ok(response.status().is_success())
    }
}

async fn read_body_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, TranscriptionError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(TranscriptionError::Api(format!(
                "response body exceeded the {limit}-byte limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Read at most `limit` bytes from a response body (used for error bodies so
/// an oversized error payload is truncated instead of discarded).
async fn read_body_prefix(mut response: reqwest::Response, limit: usize) -> Vec<u8> {
    let mut body = Vec::new();
    loop {
        if body.len() >= limit {
            break;
        }
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let take = (limit - body.len()).min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    body
}

/// Local Whisper via a real `whisper.cpp`-compatible executable.
///
/// The model file is validated on disk before every run; a small enum name
/// never pretends to download weights automatically.
#[derive(Debug, Clone)]
pub struct LocalTranscription {
    /// Path to the whisper executable.
    pub executable_path: String,
    /// Path to an existing `.bin`/`.gguf` model file.
    pub model_path: PathBuf,
    /// Wall-clock timeout applied to the whisper process.
    pub timeout: Duration,
}

impl LocalTranscription {
    /// Create a local transcriber after validating the model file on disk.
    pub fn new(
        executable_path: impl Into<String>,
        model_path: impl Into<PathBuf>,
        timeout_secs: u64,
    ) -> Result<Self, TranscriptionError> {
        if !(1..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
            return Err(TranscriptionError::InvalidConfig(format!(
                "timeout_secs must be between 1 and {MAX_TIMEOUT_SECS} (got {timeout_secs})"
            )));
        }
        let executable_path = executable_path.into();
        if executable_path.trim().is_empty() {
            return Err(TranscriptionError::InvalidConfig(
                "local whisper executable path is empty".into(),
            ));
        }
        let model_path = model_path.into();
        let metadata = std::fs::metadata(&model_path).map_err(|error| {
            TranscriptionError::InvalidConfig(format!(
                "local whisper model file {} is not readable: {error}",
                model_path.display()
            ))
        })?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(TranscriptionError::InvalidConfig(format!(
                "local whisper model {} must be a non-empty file",
                model_path.display()
            )));
        }
        let extension = model_path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .unwrap_or_default();
        if extension != "bin" && extension != "gguf" {
            return Err(TranscriptionError::InvalidConfig(format!(
                "local whisper model {} must be a .bin or .gguf file",
                model_path.display()
            )));
        }
        Ok(Self {
            executable_path,
            model_path,
            timeout: Duration::from_secs(timeout_secs),
        })
    }

    /// Transcribe using the local whisper executable.
    ///
    /// Runs with `-otxt -of <temp>/transcript -nt`, verifies the exit status,
    /// then reads and returns the real `.txt` output file (never raw
    /// timestamp-prefixed stdout).
    pub async fn transcribe<P: AsRef<Path>>(
        &self,
        audio_path: P,
        language: Option<&str>,
    ) -> Result<String, TranscriptionError> {
        let audio = audio_path.as_ref();
        let metadata = std::fs::metadata(audio).map_err(|error| {
            TranscriptionError::InvalidFormat(format!(
                "audio file {} is not readable: {error}",
                audio.display()
            ))
        })?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(TranscriptionError::InvalidFormat(format!(
                "audio file {} must be a non-empty file",
                audio.display()
            )));
        }

        let dir = tempfile::Builder::new()
            .prefix("waseemos-whisper-")
            .tempdir()
            .map_err(TranscriptionError::Io)?;
        let prefix = dir.path().join("transcript");
        let mut args = vec![
            "-m".to_string(),
            self.model_path.to_string_lossy().into_owned(),
            "-f".to_string(),
            audio.to_string_lossy().into_owned(),
            "-otxt".to_string(),
            "-of".to_string(),
            prefix.to_string_lossy().into_owned(),
            "-nt".to_string(),
        ];
        if let Some(lang) = language {
            args.push("-l".to_string());
            args.push(lang.to_string());
        }

        run_with_timeout(&self.executable_path, &args, self.timeout).await?;

        let output_file = dir.path().join("transcript.txt");
        let text = tokio::fs::read_to_string(&output_file)
            .await
            .map_err(|error| {
                TranscriptionError::Api(format!(
                    "local whisper exited successfully but did not produce {}: {error}",
                    output_file.display()
                ))
            })?;
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return Err(TranscriptionError::Api(
                "local whisper produced an empty transcript".into(),
            ));
        }
        Ok(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_model_strings_are_sent_verbatim() {
        assert_eq!(OpenAiTranscriptionModel::Whisper1.as_str(), "whisper-1");
        assert_eq!(
            OpenAiTranscriptionModel::Gpt4oTranscribe.as_str(),
            "gpt-4o-transcribe"
        );
        assert_eq!(
            OpenAiTranscriptionModel::Gpt4oMiniTranscribe.as_str(),
            "gpt-4o-mini-transcribe"
        );
        assert_eq!(
            OpenAiTranscriptionModel::parse("gpt-4o-transcribe"),
            Some(OpenAiTranscriptionModel::Gpt4oTranscribe)
        );
        assert_eq!(OpenAiTranscriptionModel::parse("tiny"), None);
    }

    #[test]
    fn test_response_format_as_str() {
        assert_eq!(ResponseFormat::Json.as_str(), "json");
        assert_eq!(ResponseFormat::Text.as_str(), "text");
        assert_eq!(ResponseFormat::Srt.as_str(), "srt");
        assert_eq!(ResponseFormat::Vtt.as_str(), "vtt");
        assert_eq!(ResponseFormat::VerboseJson.as_str(), "verbose_json");
    }

    #[test]
    fn test_whisper_config_default() {
        let config = WhisperConfig::default();
        assert_eq!(config.temperature, 0.0);
        assert!(config.api_key.is_empty());
        assert!(matches!(config.model, OpenAiTranscriptionModel::Whisper1));
        assert_eq!(config.connect_timeout_secs, 10);
        assert_eq!(config.request_timeout_secs, 300);
    }

    #[test]
    fn config_validation_rejects_bad_values() {
        let mut config = WhisperConfig {
            api_key: "test-key".into(),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
        config.temperature = 1.5;
        assert!(config.validate().is_err());
        config.temperature = 0.0;
        config.request_timeout_secs = 0;
        assert!(config.validate().is_err());
        config.request_timeout_secs = 300;
        config.base_url = "ftp://example.test".into();
        assert!(config.validate().is_err());
        config.base_url = "https://api.openai.com/v1".into();
        config.api_key = "  ".into();
        assert!(matches!(
            config.validate(),
            Err(TranscriptionError::NoApiKey)
        ));
    }

    #[test]
    fn test_transcription_response_parsing() {
        let json = r#"{
            "text": "Hello world",
            "language": "en",
            "duration": 5.5
        }"#;

        let response: TranscriptionResponse = serde_json::from_str(json).unwrap();
        assert_eq!(response.text, "Hello world");
        assert_eq!(response.language, Some("en".to_string()));
        assert_eq!(response.duration, Some(5.5));
        assert!(!response.has_word_timestamps());
    }

    #[test]
    fn test_segment_parsing() {
        let json = r#"{
            "id": 0,
            "seek": 0,
            "start": 0.0,
            "end": 2.5,
            "text": "Hello",
            "tokens": [1, 2, 3],
            "temperature": 0.0,
            "avg_logprob": -0.5,
            "compression_ratio": 0.8,
            "no_speech_prob": 0.1
        }"#;

        let segment: Segment = serde_json::from_str(json).unwrap();
        assert_eq!(segment.id, Some(0));
        assert_eq!(segment.text, "Hello");
        assert_eq!(segment.tokens, vec![1, 2, 3]);
    }

    #[test]
    fn verbose_response_without_words_or_optional_fields_parses() {
        let json = r#"{
            "task": "transcribe",
            "language": "english",
            "duration": 3.2,
            "text": "hello there",
            "segments": [
                {"id": 0, "start": 0.0, "end": 1.6, "text": "hello"},
                {"id": 1, "start": 1.6, "end": 3.2, "text": " there"}
            ]
        }"#;
        let response: TranscriptionResponse = serde_json::from_str(json).unwrap();
        assert_eq!(response.text, "hello there");
        assert!(response.words.is_none());
        assert!(!response.has_word_timestamps());
        let segments = response.segments.unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].text, "hello");
        assert!(segments[0].tokens.is_empty());
        assert!(segments[0].avg_logprob.is_none());
    }

    #[test]
    fn word_timestamps_are_kept_verbatim() {
        let json = r#"{
            "text": "hi",
            "words": [
                {"word": "hi", "start": 0.12, "end": 0.48},
                {"word": "!", "start": 0.48, "end": 0.49, "confidence": 0.5}
            ]
        }"#;
        let response: TranscriptionResponse = serde_json::from_str(json).unwrap();
        assert!(response.has_word_timestamps());
        let words = response.words.unwrap();
        assert_eq!(words[0].word, "hi");
        assert_eq!(words[0].start, 0.12);
        assert_eq!(words[0].end, 0.48);
        assert_eq!(words[1].confidence, Some(0.5));
    }

    #[test]
    fn upload_format_uses_real_extension_and_magic_bytes() {
        let wav = b"RIFF\x24\x00\x00\x00WAVEfmt ";
        let format = detect_upload_format(Path::new("clip.wav"), wav).unwrap();
        assert_eq!(format.mime_type, "audio/wav");
        assert_eq!(format.filename, "clip.wav");

        let mp3 = b"ID3\x03\x00\x00\x00";
        let format = detect_upload_format(Path::new("voice.mp3"), mp3).unwrap();
        assert_eq!(format.mime_type, "audio/mpeg");
        assert_eq!(format.filename, "voice.mp3");

        let flac = b"fLaC\x00\x00\x00\x22";
        assert_eq!(
            detect_upload_format(Path::new("x.flac"), flac)
                .unwrap()
                .mime_type,
            "audio/flac"
        );
        let ogg = b"OggS\x00\x02";
        assert_eq!(
            detect_upload_format(Path::new("x.oga"), ogg)
                .unwrap()
                .filename,
            "x.ogg"
        );
        assert_eq!(
            detect_upload_format(Path::new("x.oga"), ogg)
                .unwrap()
                .mime_type,
            "audio/ogg"
        );
        let webm = [0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42];
        assert_eq!(
            detect_upload_format(Path::new("x.webm"), &webm)
                .unwrap()
                .mime_type,
            "audio/webm"
        );
        let m4a = b"\x00\x00\x00\x18ftypM4A ";
        let format = detect_upload_format(Path::new("note.m4a"), m4a).unwrap();
        assert_eq!(format.mime_type, "audio/mp4");
        assert_eq!(format.filename, "note.m4a");
    }

    #[test]
    fn mismatched_extension_and_content_is_rejected() {
        let mp3 = b"ID3\x03\x00\x00\x00";
        let error = detect_upload_format(Path::new("fake.wav"), mp3).unwrap_err();
        assert!(
            matches!(error, TranscriptionError::InvalidFormat(_)),
            "{error}"
        );
        assert!(error.to_string().contains("mp3"), "{error}");

        let unknown = detect_upload_format(Path::new("notes.txt"), b"hello world").unwrap_err();
        assert!(matches!(unknown, TranscriptionError::InvalidFormat(_)));
    }

    #[test]
    fn unknown_extension_with_recognized_magic_gets_canonical_name() {
        let wav = b"RIFF\x24\x00\x00\x00WAVEfmt ";
        let format = detect_upload_format(Path::new("recording.bin"), wav).unwrap();
        assert_eq!(format.filename, "recording.wav");
        assert_eq!(format.mime_type, "audio/wav");
    }

    #[tokio::test]
    async fn local_transcription_validates_model_file_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.bin");
        let error = LocalTranscription::new("whisper-cli", &missing, 30).unwrap_err();
        assert!(matches!(error, TranscriptionError::InvalidConfig(_)));

        let wrong_ext = dir.path().join("model.txt");
        std::fs::write(&wrong_ext, b"weights").unwrap();
        assert!(LocalTranscription::new("whisper-cli", &wrong_ext, 30).is_err());

        let empty = dir.path().join("empty.bin");
        std::fs::write(&empty, b"").unwrap();
        assert!(LocalTranscription::new("whisper-cli", &empty, 30).is_err());

        let valid = dir.path().join("ggml-tiny.bin");
        std::fs::write(&valid, b"weights").unwrap();
        assert!(LocalTranscription::new("whisper-cli", &valid, 30).is_ok());
        assert!(LocalTranscription::new("whisper-cli", &valid, 0).is_err());
    }
}
