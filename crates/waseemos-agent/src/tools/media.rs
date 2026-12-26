//! Media tools (`audio`, `video`, `transcribe`) backed by real FFmpeg/ffprobe
//! and hosted or local speech-to-text backends.
//!
//! The tools are registered in [`super::ToolRegistry`] but hidden and denied
//! unless `tools.media.enabled` is explicitly `true`. Every execution probes
//! its real prerequisites (binaries, API key environment variable or local
//! model file) and returns an actionable error instead of simulating a result.

use super::AgentTool;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use waseemos_config::schema::{MediaToolsConfig, MediaTranscriptionBackend};
use waseemos_media::{
    probe_tool_version, AudioFormat, AudioProcessingOptions, AudioProcessor, FrameExtractionMode,
    LocalTranscription, MediaBinaries, OpenAiTranscriptionModel, TranscriptionService,
    VideoExtractOptions, VideoFormat, VideoProcessor, WhisperConfig,
};
use waseemos_types::session::SessionState;
use waseemos_types::tool::{ToolCall, ToolDefinition, ToolResult};
use waseemos_types::WaseemError;

/// Shared live media configuration for the media tools.
#[derive(Clone)]
pub struct MediaState {
    config: Arc<RwLock<MediaToolsConfig>>,
}

impl MediaState {
    /// Create shared state bound to the registry's live config cell.
    pub fn new(config: Arc<RwLock<MediaToolsConfig>>) -> Self {
        Self { config }
    }

    fn config(&self) -> MediaToolsConfig {
        self.config
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn binaries(&self) -> Result<MediaBinaries, String> {
        let config = self.config();
        MediaBinaries::with_timeout_secs(
            config.ffmpeg_path,
            config.ffprobe_path,
            config.timeout_secs,
        )
    }

    async fn require_ffprobe(&self) -> Result<MediaBinaries, String> {
        let binaries = self.binaries()?;
        probe_tool_version(&binaries.ffprobe)
            .await
            .map_err(|error| {
                format!(
                    "ffprobe prerequisite failed for '{}': {error}. Install FFmpeg (which includes ffprobe) or set tools.media.ffprobe_path.",
                    binaries.ffprobe
                )
            })?;
        Ok(binaries)
    }

    async fn require_ffmpeg(&self) -> Result<MediaBinaries, String> {
        let binaries = self.binaries()?;
        probe_tool_version(&binaries.ffmpeg)
            .await
            .map_err(|error| {
                format!(
                    "FFmpeg prerequisite failed for '{}': {error}. Install FFmpeg or set tools.media.ffmpeg_path.",
                    binaries.ffmpeg
                )
            })?;
        Ok(binaries)
    }
}

fn require_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Missing '{key}' parameter"))
}

fn optional_f64(input: &Value, key: &str) -> Result<Option<f64>, String> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("'{key}' must be a number")),
    }
}

fn optional_u32(input: &Value, key: &str) -> Result<Option<u32>, String> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| format!("'{key}' must be a non-negative integer")),
    }
}

fn optional_bool(input: &Value, key: &str, default: bool) -> Result<bool, String> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("'{key}' must be a boolean")),
    }
}

async fn check_input_file(path: &Path, max_input_mb: u64) -> Result<u64, String> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|error| format!("Input file {} is not readable: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!(
            "Input path {} is not a regular file",
            path.display()
        ));
    }
    if metadata.len() == 0 {
        return Err(format!("Input file {} is empty", path.display()));
    }
    let limit = max_input_mb.saturating_mul(1024 * 1024);
    if metadata.len() > limit {
        return Err(format!(
            "Input file {} is {} bytes which exceeds the configured tools.media.max_input_mb limit of {max_input_mb} MiB",
            path.display(),
            metadata.len()
        ));
    }
    Ok(metadata.len())
}

async fn check_duration(
    path: &Path,
    max_duration_secs: u64,
    binaries: &MediaBinaries,
) -> Result<(), String> {
    let processor = VideoProcessor::with_binaries(binaries.clone());
    let info = processor
        .get_info(path)
        .await
        .map_err(|error| format!("ffprobe could not inspect {}: {error}", path.display()))?;
    let duration = info.duration_secs();
    if duration > max_duration_secs as f64 {
        return Err(format!(
            "Input duration {duration:.1}s exceeds the configured tools.media.max_duration_secs limit of {max_duration_secs}s"
        ));
    }
    Ok(())
}

fn audio_format_from(input: &Value, output: &Path) -> Result<AudioFormat, String> {
    if let Some(name) = input.get("format").and_then(Value::as_str) {
        return AudioFormat::from_name(name)
            .ok_or_else(|| format!("Unsupported audio format '{name}'"));
    }
    AudioProcessor::detect_format(output).ok_or_else(|| {
        format!(
            "Cannot infer audio format from output path {}; pass 'format' (mp3, wav, ogg, m4a, flac, webm, mp4)",
            output.display()
        )
    })
}

fn video_format_from(input: &Value, output: &Path) -> Result<VideoFormat, String> {
    if let Some(name) = input.get("format").and_then(Value::as_str) {
        return VideoFormat::from_name(name)
            .ok_or_else(|| format!("Unsupported video format '{name}'"));
    }
    VideoProcessor::detect_format(output).ok_or_else(|| {
        format!(
            "Cannot infer video format from output path {}; pass 'format' (mp4, webm, mov, avi, mkv, flv, mpeg)",
            output.display()
        )
    })
}

/// `audio` tool: FFmpeg-backed inspection, conversion and audio extraction.
pub struct AudioTool {
    state: MediaState,
}

impl AudioTool {
    /// Create the tool sharing live media configuration.
    pub fn new(state: MediaState) -> Self {
        Self { state }
    }

    async fn run(&self, input: &Value) -> Result<String, String> {
        let action = require_str(input, "action")?;
        let path = PathBuf::from(require_str(input, "path")?);
        let config = self.state.config();
        let input_bytes = check_input_file(&path, config.max_input_mb).await?;

        match action {
            "info" => {
                let binaries = self.state.require_ffprobe().await?;
                let processor = AudioProcessor::with_binaries(binaries);
                let info = processor
                    .get_info(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(json!({
                    "action": "info",
                    "path": path.display().to_string(),
                    "bytes": input_bytes,
                    "duration_secs": info.duration_secs,
                    "formatted_duration": info.formatted_duration(),
                    "sample_rate_hz": info.sample_rate_hz,
                    "channels": info.channels,
                    "bitrate_kbps": info.bitrate_kbps,
                    "whisper_optimal": info.is_whisper_optimal(),
                })
                .to_string())
            }
            "convert" => {
                let output = PathBuf::from(require_str(input, "output")?);
                let format = audio_format_from(input, &output)?;
                let binaries = self.state.require_ffmpeg().await?;
                let defaults = AudioProcessingOptions::default();
                let options = AudioProcessingOptions {
                    sample_rate: optional_u32(input, "sample_rate")?
                        .unwrap_or(defaults.sample_rate),
                    bitrate: optional_u32(input, "bitrate")?.unwrap_or(defaults.bitrate),
                    channels: optional_u32(input, "channels")?
                        .and_then(|value| u8::try_from(value).ok())
                        .unwrap_or(defaults.channels),
                    normalize: optional_bool(input, "normalize", defaults.normalize)?,
                    remove_silence: optional_bool(
                        input,
                        "remove_silence",
                        defaults.remove_silence,
                    )?,
                    trim_start: optional_f64(input, "trim_start")?,
                    trim_end: optional_f64(input, "trim_end")?,
                };
                let processor = AudioProcessor::with_binaries(binaries);
                processor
                    .convert(&path, &output, format, options)
                    .await
                    .map_err(|error| error.to_string())?;
                let bytes = tokio::fs::metadata(&output)
                    .await
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                Ok(json!({
                    "action": "convert",
                    "input": path.display().to_string(),
                    "output": output.display().to_string(),
                    "format": format.extension(),
                    "output_bytes": bytes,
                })
                .to_string())
            }
            "extract" => {
                let output = PathBuf::from(require_str(input, "output")?);
                let format = audio_format_from(input, &output)?;
                let binaries = self.state.require_ffmpeg().await?;
                let processor = AudioProcessor::with_binaries(binaries);
                processor
                    .extract_from_video(&path, &output, format)
                    .await
                    .map_err(|error| error.to_string())?;
                let bytes = tokio::fs::metadata(&output)
                    .await
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                Ok(json!({
                    "action": "extract",
                    "input": path.display().to_string(),
                    "output": output.display().to_string(),
                    "format": format.extension(),
                    "output_bytes": bytes,
                })
                .to_string())
            }
            other => Err(format!(
                "Unknown audio action '{other}'; use one of: info, convert, extract"
            )),
        }
    }
}

#[async_trait]
impl AgentTool for AudioTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "audio".to_string(),
            description: "Inspect, convert, normalize, trim or extract audio with FFmpeg. Requires real `ffmpeg` and `ffprobe` binaries (tools.media.ffmpeg_path / tools.media.ffprobe_path or PATH); fails with an explicit prerequisite error when they are missing. Actions: `info` (ffprobe duration/sample rate/channels/bitrate), `convert` (transcode `path` to `output`; optional format, sample_rate, channels, bitrate, normalize, remove_silence, trim_start, trim_end), `extract` (extract the audio track of a video `path` to `output`)."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["info", "convert", "extract"]},
                    "path": {"type": "string", "description": "Input audio or video file path (within the agent file scope)."},
                    "output": {"type": "string", "description": "Output file path for convert/extract (within the agent file scope)."},
                    "format": {"type": "string", "description": "Output format name (mp3, wav, ogg, m4a, flac, webm, mp4); inferred from output extension when omitted."},
                    "sample_rate": {"type": "integer", "minimum": 1000, "maximum": 192000},
                    "channels": {"type": "integer", "enum": [1, 2]},
                    "bitrate": {"type": "integer", "minimum": 8, "maximum": 512, "description": "Lossy bitrate in kbps."},
                    "normalize": {"type": "boolean", "description": "Apply loudnorm normalization (default true)."},
                    "remove_silence": {"type": "boolean", "description": "Remove leading silence with silenceremove (default false)."},
                    "trim_start": {"type": "number", "minimum": 0},
                    "trim_end": {"type": "number", "minimum": 0}
                },
                "required": ["action", "path"]
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        match self.run(&call.input).await {
            Ok(content) => Ok(ToolResult::success(&call.id, content)),
            Err(error) => Ok(ToolResult::error(&call.id, error)),
        }
    }
}

/// `video` tool: FFmpeg-backed inspection, frame extraction, conversion and
/// speed-up summaries.
pub struct VideoTool {
    state: MediaState,
}

impl VideoTool {
    /// Create the tool sharing live media configuration.
    pub fn new(state: MediaState) -> Self {
        Self { state }
    }

    async fn run(&self, input: &Value) -> Result<String, String> {
        let action = require_str(input, "action")?;
        let path = PathBuf::from(require_str(input, "path")?);
        let config = self.state.config();
        let input_bytes = check_input_file(&path, config.max_input_mb).await?;
        let binaries = self.state.require_ffmpeg().await?;
        self.state.require_ffprobe().await?;
        check_duration(&path, config.max_duration_secs, &binaries).await?;
        let processor = VideoProcessor::with_binaries(binaries);

        match action {
            "info" => {
                let info = processor
                    .get_info(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let (width, height) = match info.dimensions() {
                    Some((width, height)) => (Some(width), Some(height)),
                    None => (None, None),
                };
                Ok(json!({
                    "action": "info",
                    "path": path.display().to_string(),
                    "bytes": input_bytes,
                    "duration_secs": info.duration_secs(),
                    "formatted_duration": info.formatted_duration(),
                    "size_bytes": info.size_bytes(),
                    "bit_rate_bps": info.bit_rate_bps(),
                    "width": width,
                    "height": height,
                    "frame_rate": info.video_stream().map(|stream| stream.frame_rate.clone()),
                    "has_audio": info.has_audio(),
                    "video_duration_secs": info.video_duration_secs(),
                    "audio_duration_secs": info.audio_duration_secs(),
                })
                .to_string())
            }
            "extract_frames" => {
                let output_dir = PathBuf::from(require_str(input, "output_dir")?);
                let num_frames = optional_u32(input, "num_frames")?.unwrap_or(5);
                let mode = match input.get("mode").and_then(Value::as_str) {
                    Some(name) => FrameExtractionMode::from_name(name).ok_or_else(|| {
                        format!(
                            "Unknown frame extraction mode '{name}'; use uniform, from_start, from_end or scene_change"
                        )
                    })?,
                    None => FrameExtractionMode::Uniform,
                };
                let output_width = optional_u32(input, "output_width")?.unwrap_or(640);
                let output_format = match input.get("frame_format").and_then(Value::as_str) {
                    Some(name) => {
                        waseemos_media::ImageFormat::from_name(name).ok_or_else(|| {
                            format!("Unknown frame format '{name}'; use jpeg/jpg, png, webp or bmp")
                        })?
                    }
                    None => waseemos_media::ImageFormat::Jpeg,
                };
                let options = VideoExtractOptions {
                    num_frames,
                    mode,
                    output_format,
                    output_width,
                };
                let frames = processor
                    .extract_frames(&path, &output_dir, options)
                    .await
                    .map_err(|error| error.to_string())?;
                let copied = frames
                    .copy_into(&output_dir)
                    .map_err(|error| error.to_string())?;
                let paths: Vec<String> = copied
                    .iter()
                    .map(|frame| frame.display().to_string())
                    .collect();
                Ok(json!({
                    "action": "extract_frames",
                    "input": path.display().to_string(),
                    "output_dir": output_dir.display().to_string(),
                    "count": paths.len(),
                    "frames": paths,
                })
                .to_string())
            }
            "convert" => {
                let output = PathBuf::from(require_str(input, "output")?);
                let format = video_format_from(input, &output)?;
                let width = optional_u32(input, "width")?;
                processor
                    .convert(&path, &output, format, width)
                    .await
                    .map_err(|error| error.to_string())?;
                let bytes = tokio::fs::metadata(&output)
                    .await
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                Ok(json!({
                    "action": "convert",
                    "input": path.display().to_string(),
                    "output": output.display().to_string(),
                    "format": format.extension(),
                    "output_bytes": bytes,
                })
                .to_string())
            }
            "summary" => {
                let output = PathBuf::from(require_str(input, "output")?);
                let target = optional_f64(input, "target_duration_secs")?
                    .ok_or_else(|| "Missing 'target_duration_secs' parameter".to_string())?;
                processor
                    .create_summary(&path, &output, target)
                    .await
                    .map_err(|error| error.to_string())?;
                let bytes = tokio::fs::metadata(&output)
                    .await
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                Ok(json!({
                    "action": "summary",
                    "input": path.display().to_string(),
                    "output": output.display().to_string(),
                    "target_duration_secs": target,
                    "output_bytes": bytes,
                })
                .to_string())
            }
            other => Err(format!(
                "Unknown video action '{other}'; use one of: info, extract_frames, convert, summary"
            )),
        }
    }
}

#[async_trait]
impl AgentTool for VideoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "video".to_string(),
            description: "Inspect, extract frames from, convert or speed up video with FFmpeg. Requires real `ffmpeg` and `ffprobe` binaries (tools.media.ffmpeg_path / tools.media.ffprobe_path or PATH); fails with an explicit prerequisite error when they are missing. Actions: `info` (duration, dimensions, frame rate, has_audio, stream durations), `extract_frames` (save `num_frames` JPEG/PNG frames into `output_dir`; modes uniform, from_start, from_end, scene_change), `convert` (transcode `path` to `output`; optional format, width), `summary` (speed video and audio together so the result lasts `target_duration_secs`, up to 100x; silent videos produce video-only output)."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["info", "extract_frames", "convert", "summary"]},
                    "path": {"type": "string", "description": "Input video file path (within the agent file scope)."},
                    "output": {"type": "string", "description": "Output file path for convert/summary (within the agent file scope)."},
                    "output_dir": {"type": "string", "description": "Directory to write extracted frames into (within the agent file scope)."},
                    "format": {"type": "string", "description": "Output video format for convert (mp4, webm, mov, avi, mkv, flv, mpeg); inferred from output extension when omitted."},
                    "width": {"type": "integer", "minimum": 16, "maximum": 7680},
                    "num_frames": {"type": "integer", "minimum": 1, "maximum": 100},
                    "mode": {"type": "string", "enum": ["uniform", "from_start", "from_end", "scene_change"]},
                    "output_width": {"type": "integer", "minimum": 16, "maximum": 7680},
                    "frame_format": {"type": "string", "enum": ["jpg", "jpeg", "png", "webp", "bmp"]},
                    "target_duration_secs": {"type": "number", "exclusiveMinimum": 0}
                },
                "required": ["action", "path"]
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        match self.run(&call.input).await {
            Ok(content) => Ok(ToolResult::success(&call.id, content)),
            Err(error) => Ok(ToolResult::error(&call.id, error)),
        }
    }
}

/// `transcribe` tool: speech-to-text through the configured hosted API or a
/// local `whisper.cpp` executable.
pub struct TranscribeTool {
    state: MediaState,
}

impl TranscribeTool {
    /// Create the tool sharing live media configuration.
    pub fn new(state: MediaState) -> Self {
        Self { state }
    }

    async fn run(&self, input: &Value) -> Result<String, String> {
        let action = require_str(input, "action")?;
        if action != "transcribe" && action != "translate" {
            return Err(format!(
                "Unknown transcribe action '{action}'; use one of: transcribe, translate"
            ));
        }
        let path = PathBuf::from(require_str(input, "path")?);
        let config = self.state.config();
        check_input_file(&path, config.max_input_mb).await?;
        // Duration limit is enforced whenever ffprobe is available; hosted
        // transcription itself does not require FFmpeg.
        if let Ok(binaries) = self.binaries_for_probe().await {
            check_duration(&path, config.max_duration_secs, &binaries).await?;
        }

        let transcription = &config.transcription;
        let language = input
            .get("language")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let prompt = input
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::to_string);
        let detailed = optional_bool(input, "detailed", false)?;

        match transcription.backend {
            MediaTranscriptionBackend::Hosted => {
                let api_key = std::env::var(&transcription.api_key_env)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        format!(
                            "Environment variable {} is not set or empty; set it with a hosted transcription API key or configure tools.media.transcription.backend = \"local\"",
                            transcription.api_key_env
                        )
                    })?;
                let model =
                    OpenAiTranscriptionModel::parse(&transcription.model).ok_or_else(|| {
                        format!(
                            "Unsupported tools.media.transcription.model '{}'; use one of: {}",
                            transcription.model,
                            OpenAiTranscriptionModel::all().join(", ")
                        )
                    })?;
                let whisper_config = WhisperConfig {
                    api_key,
                    model,
                    language: if action == "transcribe" {
                        language
                    } else {
                        None
                    },
                    prompt,
                    base_url: transcription.base_url.clone(),
                    ..Default::default()
                };
                let service =
                    TranscriptionService::new(whisper_config).map_err(|error| error.to_string())?;
                let response = match (action, detailed) {
                    ("translate", _) => service
                        .translate(&path)
                        .await
                        .map_err(|error| error.to_string())?,
                    ("transcribe", true) => service
                        .transcribe_detailed(&path)
                        .await
                        .map_err(|error| error.to_string())?,
                    _ => service
                        .transcribe(&path)
                        .await
                        .map_err(|error| error.to_string())?,
                };
                let mut result = json!({
                    "action": action,
                    "backend": "hosted",
                    "model": model.as_str(),
                    "text": response.text,
                    "language": response.language,
                    "duration_secs": response.duration,
                    "word_timestamps": response.has_word_timestamps(),
                });
                if let Some(words) = response.words {
                    result["words"] = json!(words
                        .into_iter()
                        .map(|word| json!({
                            "word": word.word,
                            "start": word.start,
                            "end": word.end,
                            "confidence": word.confidence,
                        }))
                        .collect::<Vec<_>>());
                }
                if let Some(segments) = response.segments {
                    result["segments"] = json!(segments
                        .into_iter()
                        .map(|segment| json!({
                            "id": segment.id,
                            "start": segment.start,
                            "end": segment.end,
                            "text": segment.text,
                        }))
                        .collect::<Vec<_>>());
                }
                Ok(result.to_string())
            }
            MediaTranscriptionBackend::Local => {
                if action == "translate" {
                    return Err(
                        "translate requires the hosted backend (tools.media.transcription.backend = \"hosted\")"
                            .to_string(),
                    );
                }
                if detailed {
                    return Err(
                        "Word timestamps (detailed: true) require the hosted backend; the local whisper backend returns plain text only"
                            .to_string(),
                    );
                }
                let local = LocalTranscription::new(
                    transcription.local_executable.clone(),
                    transcription.local_model_path.clone(),
                    config.timeout_secs,
                )
                .map_err(|error| error.to_string())?;
                let text = local
                    .transcribe(&path, language.as_deref())
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(json!({
                    "action": "transcribe",
                    "backend": "local",
                    "executable": transcription.local_executable,
                    "model_path": transcription.local_model_path,
                    "text": text,
                    "word_timestamps": false,
                })
                .to_string())
            }
        }
    }

    async fn binaries_for_probe(&self) -> Result<MediaBinaries, String> {
        let binaries = self.state.binaries()?;
        probe_tool_version(&binaries.ffprobe)
            .await
            .map_err(|error| error.to_string())?;
        Ok(binaries)
    }
}

#[async_trait]
impl AgentTool for TranscribeTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "transcribe".to_string(),
            description: "Convert speech in an audio file to text. Backend is chosen by tools.media.transcription: `hosted` calls the configured OpenAI-compatible transcription API using the API key in the environment variable named by tools.media.transcription.api_key_env (default OPENAI_API_KEY); the selected model string (whisper-1, gpt-4o-transcribe or gpt-4o-mini-transcribe) is sent verbatim; `detailed: true` requests word/segment timestamps (returned only when the API provides them — never synthesized) and `translate` produces English from any language. `local` runs the configured whisper.cpp executable with the configured .bin/.gguf model file and supports plain `transcribe` only. Input files are limited by tools.media.max_input_mb and (when ffprobe is available) tools.media.max_duration_secs."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["transcribe", "translate"]},
                    "path": {"type": "string", "description": "Input audio (or video) file path (within the agent file scope)."},
                    "language": {"type": "string", "description": "Optional ISO-639-1 language code such as 'en'."},
                    "prompt": {"type": "string", "description": "Optional prompt to guide transcription."},
                    "detailed": {"type": "boolean", "description": "Request word and segment timestamps (hosted backend only; omitted words are reported honestly)."}
                },
                "required": ["action", "path"]
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        match self.run(&call.input).await {
            Ok(content) => Ok(ToolResult::success(&call.id, content)),
            Err(error) => Ok(ToolResult::error(&call.id, error)),
        }
    }
}
