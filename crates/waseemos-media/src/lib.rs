//! # waseemos-media
//!
//! Media pipeline: audio, video, image and speech-to-text processing for
//! WaseemOS agent tools.
//!
//! - FFmpeg/ffprobe subprocesses run through [`process::run_with_timeout`]
//!   (wall-clock timeout, `kill_on_drop`, bounded stdout/stderr capture).
//! - Every operation uses a unique per-invocation temporary directory for
//!   intermediate chunks/frames so stale outputs can never leak between runs.
//! - Hosted transcription sends the selected model string verbatim, derives
//!   multipart MIME types from real file content, and never fabricates word
//!   timestamps.

pub mod audio;
pub mod image;
pub mod process;
pub mod transcribe;
pub mod video;

pub use audio::{
    AudioChunkSet, AudioError, AudioFormat, AudioInfo, AudioProcessingOptions, AudioProcessor,
};
pub use image::{ImageError, ImageFormat, ImageProcessor, ThumbnailOptions};
pub use process::{run_with_timeout, MediaBinaries, ProcessError, ProcessOutput};
pub use transcribe::{
    LocalTranscription, OpenAiTranscriptionModel, TranscriptionError, TranscriptionResponse,
    TranscriptionService, WhisperConfig,
};
pub use video::{
    ExtractedFrames, FrameExtractionMode, VideoError, VideoExtractOptions, VideoFormat, VideoInfo,
    VideoProcessor,
};

/// Run `<program> -version` and return the first non-empty version line.
///
/// Used as a real prerequisite probe for FFmpeg/ffprobe before any media tool
/// work is attempted; a missing or broken binary returns an actionable error.
pub async fn probe_tool_version(program: &str) -> Result<String, ProcessError> {
    let args = vec!["-version".to_string()];
    let output = run_with_timeout(program, &args, std::time::Duration::from_secs(10)).await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string();
    if line.is_empty() {
        return Err(ProcessError::Failed {
            program: program.to_string(),
            status: "success with empty version output".to_string(),
            stderr: output.stderr_tail,
        });
    }
    Ok(line)
}

/// Unified media processor for all content types.
#[derive(Debug, Clone)]
pub struct MediaProcessor;

impl MediaProcessor {
    /// Create a new media processor.
    pub fn new() -> Self {
        Self
    }

    /// Check if FFmpeg is available on the system (real `ffmpeg -version`).
    pub async fn check_ffmpeg() -> bool {
        probe_tool_version("ffmpeg").await.is_ok()
    }

    /// Get FFmpeg version if available.
    pub async fn ffmpeg_version() -> Option<String> {
        probe_tool_version("ffmpeg").await.ok()
    }
}

impl Default for MediaProcessor {
    fn default() -> Self {
        Self::new()
    }
}
