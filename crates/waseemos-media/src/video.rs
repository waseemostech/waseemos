//! Video processing utilities.
//!
//! Provides frame extraction, video summarization, and format conversion via
//! FFmpeg. Every FFmpeg/ffprobe invocation runs through
//! [`crate::process::run_with_timeout`] with a configurable wall-clock timeout,
//! `kill_on_drop` and bounded stderr capture.

use crate::process::{run_with_timeout, MediaBinaries, ProcessError};
use serde::{Deserialize, Deserializer};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Video processing errors.
#[derive(Error, Debug)]
pub enum VideoError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("FFmpeg error: {0}")]
    Ffmpeg(String),

    #[error("FFmpeg timed out after {0}s and was killed")]
    Timeout(u64),

    #[error("Invalid format: {0}")]
    InvalidFormat(String),

    #[error("Frame extraction error: {0}")]
    FrameExtraction(String),
}

impl From<ProcessError> for VideoError {
    fn from(error: ProcessError) -> Self {
        match error {
            ProcessError::Timeout { timeout_secs, .. } => Self::Timeout(timeout_secs),
            other => Self::Ffmpeg(other.to_string()),
        }
    }
}

/// Supported video formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoFormat {
    Mp4,
    Webm,
    Mov,
    Avi,
    Mkv,
    Flv,
    Mpeg,
}

impl VideoFormat {
    /// Get file extension.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
            Self::Mov => "mov",
            Self::Avi => "avi",
            Self::Mkv => "mkv",
            Self::Flv => "flv",
            Self::Mpeg => "mpeg",
        }
    }

    /// Get MIME type.
    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::Webm => "video/webm",
            Self::Mov => "video/quicktime",
            Self::Avi => "video/x-msvideo",
            Self::Mkv => "video/x-matroska",
            Self::Flv => "video/x-flv",
            Self::Mpeg => "video/mpeg",
        }
    }

    /// Parse a format name (case-insensitive) as used by tool inputs.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "mp4" | "m4v" => Some(Self::Mp4),
            "webm" => Some(Self::Webm),
            "mov" | "qt" => Some(Self::Mov),
            "avi" => Some(Self::Avi),
            "mkv" => Some(Self::Mkv),
            "flv" => Some(Self::Flv),
            "mpeg" | "mpg" => Some(Self::Mpeg),
            _ => None,
        }
    }
}

/// Options for video frame extraction.
#[derive(Debug, Clone)]
pub struct VideoExtractOptions {
    /// Number of frames to extract (`1..=100`).
    pub num_frames: u32,
    /// Frame extraction mode.
    pub mode: FrameExtractionMode,
    /// Output image format.
    pub output_format: super::image::ImageFormat,
    /// Output width (height auto-calculated to maintain aspect), `16..=7680`.
    pub output_width: u32,
}

impl Default for VideoExtractOptions {
    fn default() -> Self {
        Self {
            num_frames: 5,
            mode: FrameExtractionMode::Uniform,
            output_format: super::image::ImageFormat::Jpeg,
            output_width: 640,
        }
    }
}

impl VideoExtractOptions {
    /// Validate option ranges before spawning FFmpeg.
    pub fn validate(&self) -> Result<(), VideoError> {
        if !(1..=100).contains(&self.num_frames) {
            return Err(VideoError::InvalidFormat(format!(
                "num_frames must be between 1 and 100 (got {})",
                self.num_frames
            )));
        }
        if !(16..=7680).contains(&self.output_width) {
            return Err(VideoError::InvalidFormat(format!(
                "output_width must be between 16 and 7680 (got {})",
                self.output_width
            )));
        }
        Ok(())
    }
}

/// Frame extraction strategies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameExtractionMode {
    /// Extract uniformly distributed frames across video.
    Uniform,
    /// Extract frames from the start of the video.
    FromStart,
    /// Extract frames from the end of the video.
    FromEnd,
    /// Extract frames based on scene changes (requires more processing).
    SceneChange,
}

impl FrameExtractionMode {
    /// Parse a mode name (snake_case or kebab-case).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "uniform" => Some(Self::Uniform),
            "from_start" => Some(Self::FromStart),
            "from_end" => Some(Self::FromEnd),
            "scene_change" => Some(Self::SceneChange),
            _ => None,
        }
    }
}

/// Owned set of extracted frames produced by [`VideoProcessor::extract_frames`].
///
/// Frames live in a unique temporary directory created inside the caller's
/// output directory and are deleted when this guard is dropped.
#[derive(Debug)]
pub struct ExtractedFrames {
    dir: tempfile::TempDir,
    frames: Vec<PathBuf>,
}

impl ExtractedFrames {
    /// Paths to the extracted frames in ascending order.
    pub fn paths(&self) -> &[PathBuf] {
        &self.frames
    }

    /// Number of extracted frames.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no frames were extracted.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// The unique per-invocation directory holding the frames.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Copy the extracted frames into `destination` (created if missing),
    /// keeping their file names, and return the copied paths.
    pub fn copy_into(&self, destination: &Path) -> Result<Vec<PathBuf>, VideoError> {
        std::fs::create_dir_all(destination)?;
        let mut copied = Vec::with_capacity(self.frames.len());
        for frame in &self.frames {
            let name = frame
                .file_name()
                .ok_or_else(|| VideoError::FrameExtraction("frame has no file name".into()))?;
            let target = destination.join(name);
            std::fs::copy(frame, &target)?;
            copied.push(target);
        }
        Ok(copied)
    }
}

/// Maximum supported playback-speed factor for [`VideoProcessor::create_summary`].
pub const MAX_SPEED_FACTOR: f64 = 100.0;
/// Minimum supported playback-speed factor (100x slow-down).
pub const MIN_SPEED_FACTOR: f64 = 0.01;

/// Build the `atempo` factor chain whose product equals `speed`.
///
/// `atempo` only accepts factors in `0.5..=2.0` on older FFmpeg builds, so
/// larger (or smaller) speeds are expressed as several chained `atempo`
/// filters: factors of `2.0` while the remainder is above `2.0`, factors of
/// `0.5` while it is below `0.5`, and a final remainder in `[0.5, 2.0]`.
pub fn atempo_chain(speed: f64) -> Result<Vec<f64>, VideoError> {
    if !speed.is_finite() || !(MIN_SPEED_FACTOR..=MAX_SPEED_FACTOR).contains(&speed) {
        return Err(VideoError::InvalidFormat(format!(
            "speed factor must be between {MIN_SPEED_FACTOR} and {MAX_SPEED_FACTOR} (got {speed})"
        )));
    }
    let mut remaining = speed;
    let mut factors = Vec::new();
    while remaining > 2.0 {
        factors.push(2.0);
        remaining /= 2.0;
    }
    while remaining < 0.5 {
        factors.push(0.5);
        remaining /= 0.5;
    }
    factors.push(remaining);
    Ok(factors)
}

fn format_factor(value: f64) -> String {
    // Keep enough precision for the chain product to match the target speed.
    let text = format!("{value:.6}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Build the FFmpeg `-filter_complex` graph and `-map` arguments for speed-up.
///
/// Returns `(filter_complex, maps)`; when the input has no audio stream the
/// audio branch is omitted entirely so silent videos convert successfully.
pub fn build_summary_filter(
    speed: f64,
    has_audio: bool,
) -> Result<(String, Vec<String>), VideoError> {
    let factors = atempo_chain(speed)?;
    let speed_text = format_factor(speed);
    let mut graph = format!("[0:v]setpts=PTS/{speed_text}[v]");
    let mut maps = vec!["[v]".to_string()];
    if has_audio {
        let chain = factors
            .iter()
            .map(|factor| format!("atempo={}", format_factor(*factor)))
            .collect::<Vec<_>>()
            .join(",");
        graph.push_str(&format!(";[0:a]{chain}[a]"));
        maps.push("[a]".to_string());
    }
    Ok((graph, maps))
}

/// Video processing utilities.
#[derive(Debug, Clone)]
pub struct VideoProcessor {
    binaries: MediaBinaries,
}

impl VideoProcessor {
    /// Create a new video processor using `ffmpeg`/`ffprobe` from `PATH`.
    pub fn new() -> Self {
        Self {
            binaries: MediaBinaries::default(),
        }
    }

    /// Create a processor with explicit binaries and timeout.
    pub fn with_binaries(binaries: MediaBinaries) -> Self {
        Self { binaries }
    }

    /// The binaries configuration used by this processor.
    pub fn binaries(&self) -> &MediaBinaries {
        &self.binaries
    }

    fn ensure_input_file(path: &Path) -> Result<(), VideoError> {
        let metadata = std::fs::metadata(path).map_err(|error| {
            VideoError::InvalidFormat(format!(
                "Input file {} is not readable: {error}",
                path.display()
            ))
        })?;
        if !metadata.is_file() {
            return Err(VideoError::InvalidFormat(format!(
                "Input path {} is not a regular file",
                path.display()
            )));
        }
        Ok(())
    }

    async fn run_ffmpeg(&self, args: &[String]) -> Result<(), VideoError> {
        run_with_timeout(&self.binaries.ffmpeg, args, self.binaries.timeout).await?;
        Ok(())
    }

    /// Get video file information.
    pub async fn get_info<P: AsRef<Path>>(&self, path: P) -> Result<VideoInfo, VideoError> {
        let path = path.as_ref();
        Self::ensure_input_file(path)?;
        let args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-show_entries".to_string(),
            "format=duration,size,bit_rate:stream=codec_type,width,height,r_frame_rate,duration"
                .to_string(),
            "-of".to_string(),
            "json".to_string(),
            path.to_string_lossy().into_owned(),
        ];
        let output = run_with_timeout(&self.binaries.ffprobe, &args, self.binaries.timeout).await?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let info: VideoInfo = serde_json::from_str(&stdout)
            .map_err(|e| VideoError::Ffmpeg(format!("Failed to parse ffprobe output: {e}")))?;
        Ok(info)
    }

    /// Extract frames from a video into a unique temporary directory.
    ///
    /// The returned [`ExtractedFrames`] guard owns the directory; copy the
    /// frames out with [`ExtractedFrames::copy_into`] before dropping it.
    pub async fn extract_frames<P: AsRef<Path>>(
        &self,
        video_path: P,
        output_dir: P,
        options: VideoExtractOptions,
    ) -> Result<ExtractedFrames, VideoError> {
        options.validate()?;
        let video = video_path.as_ref();
        let output_dir = output_dir.as_ref();
        Self::ensure_input_file(video)?;
        tokio::fs::create_dir_all(output_dir).await?;

        let dir = tempfile::Builder::new()
            .prefix("waseemos-frames-")
            .tempdir_in(output_dir)
            .map_err(VideoError::Io)?;
        let dir_path = dir.path().to_path_buf();

        let mut frame_paths = Vec::new();
        let extension = options.output_format.extension();

        match options.mode {
            FrameExtractionMode::Uniform
            | FrameExtractionMode::FromStart
            | FrameExtractionMode::FromEnd => {
                let info = self.get_info(video).await?;
                let duration = info.duration_secs();
                if duration <= 0.0 {
                    return Err(VideoError::FrameExtraction(
                        "Could not determine video duration".into(),
                    ));
                }

                let mut timestamps = Vec::new();
                match options.mode {
                    FrameExtractionMode::Uniform => {
                        let interval = duration / (options.num_frames + 1) as f64;
                        for index in 1..=options.num_frames {
                            timestamps.push(interval * index as f64);
                        }
                    }
                    FrameExtractionMode::FromStart => {
                        let interval = duration.min(2.0) / options.num_frames as f64;
                        for index in 0..options.num_frames {
                            timestamps.push(interval * index as f64);
                        }
                    }
                    FrameExtractionMode::FromEnd => {
                        let interval = duration.min(2.0) / options.num_frames as f64;
                        for index in 0..options.num_frames {
                            let timestamp =
                                duration - (interval * (options.num_frames - index) as f64);
                            timestamps.push(timestamp.max(0.0));
                        }
                    }
                    FrameExtractionMode::SceneChange => unreachable!(),
                }

                for (index, timestamp) in timestamps.into_iter().enumerate() {
                    let output_path =
                        dir_path.join(format!("frame_{:03}.{}", index + 1, extension));
                    self.extract_frame_at(video, timestamp, &output_path, &options)
                        .await?;
                    frame_paths.push(output_path);
                }
            }
            FrameExtractionMode::SceneChange => {
                // FFmpeg scene detection filter inside this call's unique dir.
                let output_pattern = dir_path.join(format!("frame_%05d.{extension}"));
                let args = vec![
                    "-hide_banner".to_string(),
                    "-loglevel".to_string(),
                    "error".to_string(),
                    "-nostdin".to_string(),
                    "-i".to_string(),
                    video.to_string_lossy().into_owned(),
                    "-vf".to_string(),
                    format!("select='gt(scene,0.4)',scale={}:-1", options.output_width),
                    "-vsync".to_string(),
                    "vfr".to_string(),
                    "-frame_pts".to_string(),
                    "1".to_string(),
                    "-y".to_string(),
                    output_pattern.to_string_lossy().into_owned(),
                ];
                self.run_ffmpeg(&args).await?;

                let mut entries = tokio::fs::read_dir(&dir_path).await?;
                while let Some(entry) = entries.next_entry().await? {
                    let path = entry.path();
                    if path.extension().map(|e| e == extension).unwrap_or(false) {
                        frame_paths.push(path);
                    }
                }
                frame_paths.sort_by_key(|path| natural_frame_index(path));
            }
        }

        Ok(ExtractedFrames {
            dir,
            frames: frame_paths,
        })
    }

    /// Extract a single frame at a specific timestamp.
    async fn extract_frame_at(
        &self,
        video: &Path,
        timestamp: f64,
        output: &Path,
        options: &VideoExtractOptions,
    ) -> Result<(), VideoError> {
        let args = vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-ss".to_string(),
            timestamp.to_string(),
            "-i".to_string(),
            video.to_string_lossy().into_owned(),
            "-vframes".to_string(),
            "1".to_string(),
            "-q:v".to_string(),
            "2".to_string(),
            "-vf".to_string(),
            format!("scale={}:-1", options.output_width),
            "-y".to_string(),
            output.to_string_lossy().into_owned(),
        ];
        self.run_ffmpeg(&args).await
    }

    /// Convert video to a different format.
    pub async fn convert<P: AsRef<Path>>(
        &self,
        input: P,
        output: P,
        format: VideoFormat,
        target_width: Option<u32>,
    ) -> Result<(), VideoError> {
        let input = input.as_ref();
        let output = output.as_ref();
        Self::ensure_input_file(input)?;
        if let Some(width) = target_width {
            if !(16..=7680).contains(&width) {
                return Err(VideoError::InvalidFormat(format!(
                    "target width must be between 16 and 7680 (got {width})"
                )));
            }
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }

        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            input.to_string_lossy().into_owned(),
            "-y".to_string(),
        ];

        // Video codec
        match format {
            VideoFormat::Mp4 => {
                args.extend(
                    [
                        "-c:v", "libx264", "-preset", "medium", "-crf", "23", "-c:a", "aac",
                    ]
                    .map(String::from),
                );
            }
            VideoFormat::Webm => {
                args.extend(
                    [
                        "-c:v",
                        "libvpx-vp9",
                        "-crf",
                        "30",
                        "-b:v",
                        "0",
                        "-c:a",
                        "libopus",
                    ]
                    .map(String::from),
                );
            }
            VideoFormat::Mov => {
                args.extend(["-c:v", "libx264", "-c:a", "aac"].map(String::from));
            }
            _ => {
                // Use default codecs
            }
        }

        if let Some(width) = target_width {
            args.push("-vf".to_string());
            args.push(format!("scale={width}:-2"));
        }

        args.push(output.to_string_lossy().into_owned());
        self.run_ffmpeg(&args).await
    }

    /// Create a video summary (shortened version) by speeding up video and
    /// audio to fit `target_duration_secs`.
    ///
    /// Audio is sped up with a chained `atempo` graph whose product equals the
    /// video speed (no 2.0x clamp), and the audio branch is omitted cleanly
    /// when the input has no audio stream.
    pub async fn create_summary<P: AsRef<Path>>(
        &self,
        input: P,
        output: P,
        target_duration_secs: f64,
    ) -> Result<(), VideoError> {
        let input = input.as_ref();
        let output = output.as_ref();
        Self::ensure_input_file(input)?;
        if !target_duration_secs.is_finite() || target_duration_secs <= 0.0 {
            return Err(VideoError::InvalidFormat(
                "target_duration_secs must be a positive number".into(),
            ));
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }

        let info = self.get_info(input).await?;
        let duration = info.duration_secs();
        if duration <= 0.0 {
            return Err(VideoError::FrameExtraction(
                "Could not determine video duration".into(),
            ));
        }

        let speed_factor = duration / target_duration_secs;
        let has_audio = info.has_audio();
        let (filter_complex, maps) = build_summary_filter(speed_factor, has_audio)?;

        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            input.to_string_lossy().into_owned(),
            "-filter_complex".to_string(),
            filter_complex,
        ];
        for map in maps {
            args.push("-map".to_string());
            args.push(map);
        }
        args.extend(
            ["-c:v", "libx264", "-preset", "fast", "-pix_fmt", "yuv420p"].map(String::from),
        );
        if has_audio {
            args.extend(["-c:a", "aac", "-b:a", "128k"].map(String::from));
        } else {
            args.push("-an".to_string());
        }
        args.push("-y".to_string());
        args.push(output.to_string_lossy().into_owned());
        self.run_ffmpeg(&args).await
    }

    /// Detect video format from file extension.
    pub fn detect_format<P: AsRef<Path>>(path: P) -> Option<VideoFormat> {
        let ext = path
            .as_ref()
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());

        match ext.as_deref() {
            Some("mp4") | Some("m4v") => Some(VideoFormat::Mp4),
            Some("webm") => Some(VideoFormat::Webm),
            Some("mov") | Some("qt") => Some(VideoFormat::Mov),
            Some("avi") => Some(VideoFormat::Avi),
            Some("mkv") => Some(VideoFormat::Mkv),
            Some("flv") => Some(VideoFormat::Flv),
            Some("mpeg") | Some("mpg") => Some(VideoFormat::Mpeg),
            _ => None,
        }
    }

    /// Check if a file is a video by extension.
    pub fn is_video_file<P: AsRef<Path>>(path: P) -> bool {
        Self::detect_format(path).is_some()
    }
}

impl Default for VideoProcessor {
    fn default() -> Self {
        Self::new()
    }
}

fn natural_frame_index(path: &Path) -> u64 {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.trim_start_matches("frame_").parse::<u64>().ok())
        .unwrap_or(u64::MAX)
}

fn deserialize_optional_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => Some(text),
        Some(serde_json::Value::Number(number)) => Some(number.to_string()),
        Some(other) => Some(other.to_string()),
    })
}

/// Video file information (from ffprobe JSON output).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VideoInfo {
    #[serde(default)]
    pub format: VideoFormatInfo,
    #[serde(default)]
    pub streams: Vec<VideoStreamInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct VideoFormatInfo {
    /// Container duration in seconds as a decimal string (may be absent).
    #[serde(default)]
    pub duration: String,
    /// File size in bytes as a decimal string (may be absent).
    #[serde(default)]
    pub size: String,
    /// Overall bit rate; ffprobe omits this for some containers/codecs and
    /// reports it as a string (older builds) or number (newer builds).
    #[serde(default, deserialize_with = "deserialize_optional_string")]
    pub bit_rate: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct VideoStreamInfo {
    /// `"video"`, `"audio"`, `"subtitle"`, ...
    #[serde(default)]
    pub codec_type: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default, rename = "r_frame_rate")]
    pub frame_rate: String,
    /// Stream duration in seconds as a decimal string (may be absent).
    #[serde(default, deserialize_with = "deserialize_optional_string")]
    pub duration: Option<String>,
}

impl VideoInfo {
    /// Get duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        self.format.duration.parse().unwrap_or(0.0)
    }

    /// Get file size in bytes.
    pub fn size_bytes(&self) -> u64 {
        self.format.size.parse().unwrap_or(0)
    }

    /// Overall bit rate in bits per second when reported by ffprobe.
    pub fn bit_rate_bps(&self) -> Option<u64> {
        self.format.bit_rate.as_deref()?.parse().ok()
    }

    /// Whether any audio stream is present.
    pub fn has_audio(&self) -> bool {
        self.audio_stream().is_some()
    }

    /// First video stream, if any.
    pub fn video_stream(&self) -> Option<&VideoStreamInfo> {
        self.streams
            .iter()
            .find(|stream| stream.codec_type.as_deref() == Some("video"))
    }

    /// First audio stream, if any.
    pub fn audio_stream(&self) -> Option<&VideoStreamInfo> {
        self.streams
            .iter()
            .find(|stream| stream.codec_type.as_deref() == Some("audio"))
    }

    /// Get video dimensions from the first video stream with width/height.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.streams
            .iter()
            .filter(|stream| {
                stream
                    .codec_type
                    .as_deref()
                    .map(|kind| kind == "video")
                    .unwrap_or(true)
            })
            .find_map(|stream| stream.width.zip(stream.height))
    }

    /// Duration of the first audio stream in seconds, falling back to the
    /// container duration when the stream does not report its own duration.
    pub fn audio_duration_secs(&self) -> Option<f64> {
        let stream = self.audio_stream()?;
        stream
            .duration
            .as_deref()
            .and_then(|value| value.parse::<f64>().ok())
            .or_else(|| {
                let duration = self.duration_secs();
                (duration > 0.0).then_some(duration)
            })
    }

    /// Duration of the first video stream in seconds, falling back to the
    /// container duration when the stream does not report its own duration.
    pub fn video_duration_secs(&self) -> Option<f64> {
        let stream = self.video_stream()?;
        stream
            .duration
            .as_deref()
            .and_then(|value| value.parse::<f64>().ok())
            .or_else(|| {
                let duration = self.duration_secs();
                (duration > 0.0).then_some(duration)
            })
    }

    /// Format duration as HH:MM:SS.
    pub fn formatted_duration(&self) -> String {
        let secs = self.duration_secs() as u64;
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        let secs = secs % 60;
        format!("{:02}:{:02}:{:02}", hours, mins, secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_video_format_extensions() {
        assert_eq!(VideoFormat::Mp4.extension(), "mp4");
        assert_eq!(VideoFormat::Webm.extension(), "webm");
        assert_eq!(VideoFormat::Mov.mime_type(), "video/quicktime");
    }

    #[test]
    fn test_detect_format() {
        assert_eq!(
            VideoProcessor::detect_format("video.mp4"),
            Some(VideoFormat::Mp4)
        );
        assert_eq!(
            VideoProcessor::detect_format("movie.MOV"),
            Some(VideoFormat::Mov)
        );
        assert_eq!(
            VideoProcessor::detect_format("clip.webm"),
            Some(VideoFormat::Webm)
        );
        assert_eq!(VideoProcessor::detect_format("file.txt"), None);
    }

    #[test]
    fn test_is_video_file() {
        assert!(VideoProcessor::is_video_file("video.mp4"));
        assert!(VideoProcessor::is_video_file("movie.avi"));
        assert!(!VideoProcessor::is_video_file("audio.mp3"));
        assert!(!VideoProcessor::is_video_file("image.jpg"));
    }

    #[test]
    fn test_frame_extraction_mode() {
        assert_eq!(FrameExtractionMode::Uniform, FrameExtractionMode::Uniform);
        assert_ne!(FrameExtractionMode::FromStart, FrameExtractionMode::FromEnd);
    }

    #[test]
    fn test_extract_options_default() {
        let opts = VideoExtractOptions::default();
        assert_eq!(opts.num_frames, 5);
        assert_eq!(opts.output_width, 640);
        assert!(matches!(opts.mode, FrameExtractionMode::Uniform));
    }

    #[test]
    fn atempo_chain_products_equal_requested_speed() {
        for speed in [
            0.25_f64, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 8.0, 12.5, 50.0, 100.0,
        ] {
            let chain = atempo_chain(speed).unwrap();
            let product: f64 = chain.iter().product();
            assert!(
                (product - speed).abs() <= speed * 1e-9,
                "speed {speed}: chain {chain:?} product {product}"
            );
            for factor in &chain {
                assert!(
                    (0.5..=2.0).contains(factor),
                    "factor {factor} out of atempo range for speed {speed}"
                );
            }
        }
        assert_eq!(atempo_chain(8.0).unwrap(), vec![2.0, 2.0, 2.0]);
        assert_eq!(atempo_chain(4.0).unwrap(), vec![2.0, 2.0]);
        assert!(atempo_chain(0.0).is_err());
        assert!(atempo_chain(101.0).is_err());
        assert!(atempo_chain(f64::NAN).is_err());
    }

    #[test]
    fn summary_filter_chains_audio_and_handles_silent_video() {
        let (graph, maps) = build_summary_filter(8.0, true).unwrap();
        assert!(graph.contains("[0:v]setpts=PTS/8[v]"), "{graph}");
        assert!(
            graph.contains("[0:a]atempo=2,atempo=2,atempo=2[a]"),
            "audio must be sped up by a chained atempo whose product is 8: {graph}"
        );
        assert_eq!(maps, vec!["[v]".to_string(), "[a]".to_string()]);

        let (silent_graph, silent_maps) = build_summary_filter(4.0, false).unwrap();
        assert!(
            silent_graph.contains("[0:v]setpts=PTS/4[v]"),
            "{silent_graph}"
        );
        assert!(!silent_graph.contains("[0:a]"), "{silent_graph}");
        assert!(!silent_graph.contains("atempo"), "{silent_graph}");
        assert_eq!(silent_maps, vec!["[v]".to_string()]);
    }

    #[test]
    fn format_info_parses_missing_and_numeric_bit_rate() {
        let missing = r#"{"format":{"duration":"4.000000","size":"12345"},"streams":[]}"#;
        let info: VideoInfo = serde_json::from_str(missing).unwrap();
        assert_eq!(info.format.bit_rate, None);
        assert_eq!(info.bit_rate_bps(), None);
        assert_eq!(info.duration_secs(), 4.0);

        let numeric =
            r#"{"format":{"duration":"4.0","size":"100","bit_rate":128000},"streams":[]}"#;
        let info: VideoInfo = serde_json::from_str(numeric).unwrap();
        assert_eq!(info.format.bit_rate.as_deref(), Some("128000"));
        assert_eq!(info.bit_rate_bps(), Some(128_000));

        let stringly =
            r#"{"format":{"duration":"4.0","size":"100","bit_rate":"64000"},"streams":[]}"#;
        let info: VideoInfo = serde_json::from_str(stringly).unwrap();
        assert_eq!(info.bit_rate_bps(), Some(64_000));
    }

    #[test]
    fn audio_and_video_streams_are_detected() {
        let json = r#"{
            "format": {"duration": "4.0", "size": "1000"},
            "streams": [
                {"codec_type": "video", "width": 320, "height": 240, "r_frame_rate": "30/1", "duration": "4.0"},
                {"codec_type": "audio", "r_frame_rate": "0/0", "duration": "3.9"}
            ]
        }"#;
        let info: VideoInfo = serde_json::from_str(json).unwrap();
        assert!(info.has_audio());
        assert_eq!(info.dimensions(), Some((320, 240)));
        assert_eq!(info.audio_duration_secs(), Some(3.9));
        assert_eq!(info.video_duration_secs(), Some(4.0));

        let silent = r#"{"format":{"duration":"4.0"},"streams":[{"codec_type":"video","width":320,"height":240,"r_frame_rate":"30/1"}]}"#;
        let info: VideoInfo = serde_json::from_str(silent).unwrap();
        assert!(!info.has_audio());
        assert_eq!(info.audio_duration_secs(), None);
        assert_eq!(info.video_duration_secs(), Some(4.0));
    }
}
