//! Audio processing utilities.
//!
//! Provides format conversion, resampling, silence removal, loudness
//! normalization and preparation for transcription services. Every FFmpeg and
//! ffprobe invocation runs through [`crate::process::run_with_timeout`] with a
//! configurable wall-clock timeout, `kill_on_drop` and bounded stderr capture.

use crate::process::{run_with_timeout, MediaBinaries, ProcessError};
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

/// Audio processing errors.
#[derive(Error, Debug)]
pub enum AudioError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("FFmpeg error: {0}")]
    Ffmpeg(String),

    #[error("FFmpeg timed out after {0}s and was killed")]
    Timeout(u64),

    #[error("Invalid format: {0}")]
    InvalidFormat(String),

    #[error("Resample error: {0}")]
    Resample(String),
}

impl From<ProcessError> for AudioError {
    fn from(error: ProcessError) -> Self {
        match error {
            ProcessError::Timeout { timeout_secs, .. } => Self::Timeout(timeout_secs),
            other => Self::Ffmpeg(other.to_string()),
        }
    }
}

/// Supported audio formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    Wav,
    Ogg,
    M4a,
    Flac,
    Webm,
    Mp4,
}

impl AudioFormat {
    /// Get file extension.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Ogg => "ogg",
            Self::M4a => "m4a",
            Self::Flac => "flac",
            Self::Webm => "webm",
            Self::Mp4 => "mp4",
        }
    }

    /// Get MIME type.
    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Wav => "audio/wav",
            Self::Ogg => "audio/ogg",
            Self::M4a => "audio/mp4",
            Self::Flac => "audio/flac",
            Self::Webm => "audio/webm",
            Self::Mp4 => "audio/mp4",
        }
    }

    /// Check if format is lossless.
    pub fn is_lossless(&self) -> bool {
        matches!(self, Self::Flac | Self::Wav)
    }

    /// Get typical bitrate in kbps.
    pub fn typical_bitrate(&self) -> u32 {
        match self {
            Self::Mp3 => 192,
            Self::Wav => 1411, // CD quality
            Self::Ogg => 160,
            Self::M4a => 256,
            Self::Flac => 1000, // Variable, ~50% of WAV
            Self::Webm => 128,
            Self::Mp4 => 256,
        }
    }

    /// Parse a format name (case-insensitive) as used by tool inputs.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "mp3" => Some(Self::Mp3),
            "wav" => Some(Self::Wav),
            "ogg" | "oga" => Some(Self::Ogg),
            "m4a" | "m4b" => Some(Self::M4a),
            "flac" => Some(Self::Flac),
            "webm" => Some(Self::Webm),
            "mp4" | "m4p" => Some(Self::Mp4),
            _ => None,
        }
    }
}

/// Audio processing options.
#[derive(Debug, Clone)]
pub struct AudioProcessingOptions {
    /// Target sample rate (Hz), `1000..=192000`.
    pub sample_rate: u32,
    /// Target bitrate for lossy formats (kbps), `8..=512`.
    pub bitrate: u32,
    /// Number of channels (1=mono, 2=stereo).
    pub channels: u8,
    /// Normalize audio levels (`loudnorm`).
    pub normalize: bool,
    /// Remove leading silence (`silenceremove`).
    pub remove_silence: bool,
    /// Trim start (seconds).
    pub trim_start: Option<f64>,
    /// Trim end (seconds).
    pub trim_end: Option<f64>,
}

impl Default for AudioProcessingOptions {
    fn default() -> Self {
        Self {
            sample_rate: 16000, // 16kHz is optimal for Whisper
            bitrate: 128,
            channels: 1, // Mono is fine for speech
            normalize: true,
            remove_silence: false,
            trim_start: None,
            trim_end: None,
        }
    }
}

impl AudioProcessingOptions {
    /// Options optimized for Whisper transcription.
    pub fn for_whisper() -> Self {
        Self {
            sample_rate: 16000,
            bitrate: 96,
            channels: 1,
            normalize: true,
            remove_silence: true,
            trim_start: None,
            trim_end: None,
        }
    }

    /// Options for high quality audio.
    pub fn high_quality() -> Self {
        Self {
            sample_rate: 48000,
            bitrate: 320,
            channels: 2,
            normalize: false,
            remove_silence: false,
            trim_start: None,
            trim_end: None,
        }
    }

    /// Validate option ranges before any subprocess is spawned.
    pub fn validate(&self) -> Result<(), AudioError> {
        if !(1000..=192_000).contains(&self.sample_rate) {
            return Err(AudioError::InvalidFormat(format!(
                "sample_rate must be between 1000 and 192000 Hz (got {})",
                self.sample_rate
            )));
        }
        if !(8..=512).contains(&self.bitrate) {
            return Err(AudioError::InvalidFormat(format!(
                "bitrate must be between 8 and 512 kbps (got {})",
                self.bitrate
            )));
        }
        if !(1..=2).contains(&self.channels) {
            return Err(AudioError::InvalidFormat(format!(
                "channels must be 1 or 2 (got {})",
                self.channels
            )));
        }
        for (name, value) in [("trim_start", self.trim_start), ("trim_end", self.trim_end)] {
            if let Some(seconds) = value {
                if !seconds.is_finite() || seconds < 0.0 {
                    return Err(AudioError::InvalidFormat(format!(
                        "{name} must be a non-negative finite number of seconds"
                    )));
                }
            }
        }
        if let (Some(start), Some(end)) = (self.trim_start, self.trim_end) {
            if end <= start {
                return Err(AudioError::InvalidFormat(format!(
                    "trim_end ({end}s) must be greater than trim_start ({start}s)"
                )));
            }
        }
        Ok(())
    }
}

/// Codec arguments for an audio output format at the configured bitrate.
fn codec_args(format: AudioFormat, bitrate_kbps: u32) -> Vec<String> {
    let bitrate = format!("{bitrate_kbps}k");
    let pairs: [&str; 2] = match format {
        AudioFormat::Mp3 => ["-c:a", "libmp3lame"],
        AudioFormat::Wav => ["-c:a", "pcm_s16le"],
        AudioFormat::Ogg => ["-c:a", "libvorbis"],
        AudioFormat::M4a | AudioFormat::Mp4 => ["-c:a", "aac"],
        AudioFormat::Flac => ["-c:a", "flac"],
        AudioFormat::Webm => ["-c:a", "libopus"],
    };
    let mut args = vec![pairs[0].to_string(), pairs[1].to_string()];
    match format {
        AudioFormat::Mp3 | AudioFormat::M4a | AudioFormat::Mp4 | AudioFormat::Webm => {
            args.push("-b:a".to_string());
            args.push(bitrate);
        }
        AudioFormat::Ogg => {
            args.push("-q:a".to_string());
            args.push("4".to_string());
        }
        AudioFormat::Wav | AudioFormat::Flac => {}
    }
    args
}

/// Build the single FFmpeg `-af` filter chain for the enabled filters.
///
/// FFmpeg only honours the last `-af` option when the flag is repeated, so all
/// filters are combined into one comma-separated chain in this documented
/// order: loudness normalization first, then leading-silence removal.
pub fn build_filter_chain(options: &AudioProcessingOptions) -> Option<String> {
    let mut filters = Vec::new();
    if options.normalize {
        filters.push("loudnorm=I=-16:TP=-1.5:LRA=11".to_string());
    }
    if options.remove_silence {
        filters.push(
            "silenceremove=start_periods=1:start_duration=0.5:start_threshold=-50dB".to_string(),
        );
    }
    if filters.is_empty() {
        None
    } else {
        Some(filters.join(","))
    }
}

/// Build the complete FFmpeg argument vector for [`AudioProcessor::convert`].
///
/// Kept as a pure function so unit tests can assert the exact argument shape
/// (in particular: exactly one `-af` flag containing every enabled filter).
pub fn convert_args(
    input: &Path,
    output: &Path,
    format: AudioFormat,
    options: &AudioProcessingOptions,
) -> Result<Vec<String>, AudioError> {
    options.validate()?;
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-i".to_string(),
        input.to_string_lossy().into_owned(),
        "-y".to_string(),
    ];
    args.extend(codec_args(format, options.bitrate));
    args.push("-ar".to_string());
    args.push(options.sample_rate.to_string());
    args.push("-ac".to_string());
    args.push(options.channels.to_string());

    if let Some(filters) = build_filter_chain(options) {
        args.push("-af".to_string());
        args.push(filters);
    }

    if let Some(start) = options.trim_start {
        args.push("-ss".to_string());
        args.push(start.to_string());
    }
    if let Some(end) = options.trim_end {
        args.push("-t".to_string());
        args.push((end - options.trim_start.unwrap_or(0.0)).to_string());
    }

    args.push(output.to_string_lossy().into_owned());
    Ok(args)
}

/// Owned set of chunk files produced by [`AudioProcessor::split_into_chunks`].
///
/// The chunks live in a unique temporary directory created inside the caller's
/// output directory. The directory (and therefore every chunk) is removed
/// automatically when this guard is dropped, so repeated invocations can never
/// mix stale chunks from earlier runs.
#[derive(Debug)]
pub struct AudioChunkSet {
    dir: tempfile::TempDir,
    chunks: Vec<PathBuf>,
}

impl AudioChunkSet {
    /// Paths to the generated chunks in ascending order.
    pub fn paths(&self) -> &[PathBuf] {
        &self.chunks
    }

    /// Number of chunks.
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    /// Whether no chunks were produced.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// The unique per-invocation directory holding the chunks.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }
}

/// Audio processing utilities.
#[derive(Debug, Clone)]
pub struct AudioProcessor {
    binaries: MediaBinaries,
}

impl AudioProcessor {
    /// Create a new audio processor using `ffmpeg`/`ffprobe` from `PATH`.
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

    fn ensure_input_file(path: &Path) -> Result<(), AudioError> {
        let metadata = std::fs::metadata(path).map_err(|error| {
            AudioError::InvalidFormat(format!(
                "Input file {} is not readable: {error}",
                path.display()
            ))
        })?;
        if !metadata.is_file() {
            return Err(AudioError::InvalidFormat(format!(
                "Input path {} is not a regular file",
                path.display()
            )));
        }
        Ok(())
    }

    async fn run_ffmpeg(&self, args: &[String]) -> Result<(), AudioError> {
        run_with_timeout(&self.binaries.ffmpeg, args, self.binaries.timeout).await?;
        Ok(())
    }

    /// Convert audio file to a different format using FFmpeg.
    pub async fn convert<P: AsRef<Path>>(
        &self,
        input: P,
        output: P,
        format: AudioFormat,
        options: AudioProcessingOptions,
    ) -> Result<(), AudioError> {
        let input = input.as_ref();
        let output = output.as_ref();
        Self::ensure_input_file(input)?;
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let args = convert_args(input, output, format, &options)?;
        self.run_ffmpeg(&args).await
    }

    /// Extract audio from a video file.
    pub async fn extract_from_video<P: AsRef<Path>>(
        &self,
        video_path: P,
        output_audio: P,
        format: AudioFormat,
    ) -> Result<(), AudioError> {
        let video = video_path.as_ref();
        let output = output_audio.as_ref();
        Self::ensure_input_file(video)?;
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
            video.to_string_lossy().into_owned(),
            "-vn".to_string(),
        ];
        args.extend(codec_args(format, 160));
        args.extend([
            "-ar".to_string(),
            "16000".to_string(),
            "-ac".to_string(),
            "1".to_string(),
            "-y".to_string(),
            output.to_string_lossy().into_owned(),
        ]);
        self.run_ffmpeg(&args).await
    }

    /// Get audio file information via ffprobe.
    pub async fn get_info<P: AsRef<Path>>(&self, path: P) -> Result<AudioInfo, AudioError> {
        let path = path.as_ref();
        Self::ensure_input_file(path)?;
        let args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-show_entries".to_string(),
            "format=duration,bit_rate:stream=sample_rate,channels".to_string(),
            "-of".to_string(),
            "default=noprint_wrappers=1".to_string(),
            path.to_string_lossy().into_owned(),
        ];
        let output = run_with_timeout(&self.binaries.ffprobe, &args, self.binaries.timeout).await?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut info = AudioInfo::default();

        for line in stdout.lines() {
            if let Some((key, value)) = line.split_once('=') {
                match key.trim() {
                    "duration" => {
                        info.duration_secs = value.trim().parse().unwrap_or(0.0);
                    }
                    "bit_rate" => {
                        info.bitrate_kbps = value.trim().parse::<u64>().unwrap_or(0) as u32 / 1000;
                    }
                    "sample_rate" => {
                        info.sample_rate_hz = value.trim().parse().unwrap_or(0);
                    }
                    "channels" => {
                        info.channels = value.trim().parse().unwrap_or(0) as u8;
                    }
                    _ => {}
                }
            }
        }

        Ok(info)
    }

    /// Split audio into chunks (for long audio processing).
    ///
    /// Chunks are written into a unique temporary directory created inside
    /// `output_dir` and returned in an [`AudioChunkSet`] guard; pre-existing
    /// files in `output_dir` (for example `chunk_000.mp3` left by an earlier
    /// run) are never included and the unique directory is removed on drop.
    pub async fn split_into_chunks<P: AsRef<Path>>(
        &self,
        input: P,
        output_dir: P,
        chunk_duration_secs: u64,
        format: AudioFormat,
    ) -> Result<AudioChunkSet, AudioError> {
        let input = input.as_ref();
        let output_dir = output_dir.as_ref();
        Self::ensure_input_file(input)?;
        if !(1..=3600).contains(&chunk_duration_secs) {
            return Err(AudioError::InvalidFormat(format!(
                "chunk_duration_secs must be between 1 and 3600 (got {chunk_duration_secs})"
            )));
        }
        tokio::fs::create_dir_all(output_dir).await?;

        let dir = tempfile::Builder::new()
            .prefix("waseemos-chunks-")
            .tempdir_in(output_dir)
            .map_err(AudioError::Io)?;
        let output_pattern = dir
            .path()
            .join(format!("chunk_%03d.{}", format.extension()));

        let args = vec![
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-nostdin".to_string(),
            "-i".to_string(),
            input.to_string_lossy().into_owned(),
            "-f".to_string(),
            "segment".to_string(),
            "-segment_time".to_string(),
            chunk_duration_secs.to_string(),
            "-c".to_string(),
            "copy".to_string(),
            "-y".to_string(),
            output_pattern.to_string_lossy().into_owned(),
        ];
        self.run_ffmpeg(&args).await?;

        // List only the chunks generated in this call's unique directory.
        let mut chunks = Vec::new();
        let mut entries = tokio::fs::read_dir(dir.path()).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            let is_chunk = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with("chunk_"))
                .unwrap_or(false);
            if is_chunk
                && path
                    .extension()
                    .map(|e| e == format.extension())
                    .unwrap_or(false)
            {
                chunks.push(path);
            }
        }
        chunks.sort();
        Ok(AudioChunkSet { dir, chunks })
    }

    /// Detect audio format from file extension.
    pub fn detect_format<P: AsRef<Path>>(path: P) -> Option<AudioFormat> {
        let ext = path
            .as_ref()
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());

        match ext.as_deref() {
            Some("mp3") => Some(AudioFormat::Mp3),
            Some("wav") => Some(AudioFormat::Wav),
            Some("ogg") | Some("oga") => Some(AudioFormat::Ogg),
            Some("m4a") | Some("m4b") => Some(AudioFormat::M4a),
            Some("flac") => Some(AudioFormat::Flac),
            Some("webm") => Some(AudioFormat::Webm),
            Some("mp4") | Some("m4p") => Some(AudioFormat::Mp4),
            _ => None,
        }
    }
}

impl Default for AudioProcessor {
    fn default() -> Self {
        Self::new()
    }
}

/// Audio file information.
#[derive(Debug, Clone, Default)]
pub struct AudioInfo {
    /// Duration in seconds.
    pub duration_secs: f64,
    /// Sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Number of channels.
    pub channels: u8,
    /// Bitrate in kbps.
    pub bitrate_kbps: u32,
}

impl AudioInfo {
    /// Check if audio is suitable for Whisper (16kHz, mono).
    pub fn is_whisper_optimal(&self) -> bool {
        self.sample_rate_hz == 16000 && self.channels == 1
    }

    /// Format duration as MM:SS.
    pub fn formatted_duration(&self) -> String {
        let mins = (self.duration_secs / 60.0) as u64;
        let secs = (self.duration_secs % 60.0) as u64;
        format!("{:02}:{:02}", mins, secs)
    }
}

/// Default per-command timeout for direct callers that need a `Duration`.
pub fn default_timeout() -> Duration {
    Duration::from_secs(crate::process::DEFAULT_TIMEOUT_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_audio_format_extensions() {
        assert_eq!(AudioFormat::Mp3.extension(), "mp3");
        assert_eq!(AudioFormat::Wav.extension(), "wav");
        assert_eq!(AudioFormat::Ogg.mime_type(), "audio/ogg");
    }

    #[test]
    fn test_detect_format() {
        assert_eq!(
            AudioProcessor::detect_format("audio.mp3"),
            Some(AudioFormat::Mp3)
        );
        assert_eq!(
            AudioProcessor::detect_format("sound.WAV"),
            Some(AudioFormat::Wav)
        );
        assert_eq!(
            AudioProcessor::detect_format("recording.m4a"),
            Some(AudioFormat::M4a)
        );
        assert_eq!(AudioProcessor::detect_format("file.txt"), None);
    }

    #[test]
    fn test_is_lossless() {
        assert!(AudioFormat::Flac.is_lossless());
        assert!(AudioFormat::Wav.is_lossless());
        assert!(!AudioFormat::Mp3.is_lossless());
        assert!(!AudioFormat::Ogg.is_lossless());
    }

    #[test]
    fn test_audio_info_whisper_optimal() {
        let info = AudioInfo {
            duration_secs: 60.0,
            sample_rate_hz: 16000,
            channels: 1,
            bitrate_kbps: 128,
        };
        assert!(info.is_whisper_optimal());

        let info_stereo = AudioInfo {
            duration_secs: 60.0,
            sample_rate_hz: 16000,
            channels: 2,
            bitrate_kbps: 128,
        };
        assert!(!info_stereo.is_whisper_optimal());
    }

    #[test]
    fn test_formatted_duration() {
        let info = AudioInfo {
            duration_secs: 125.5,
            sample_rate_hz: 16000,
            channels: 1,
            bitrate_kbps: 128,
        };
        assert_eq!(info.formatted_duration(), "02:05");
    }

    #[test]
    fn test_whisper_options() {
        let opts = AudioProcessingOptions::for_whisper();
        assert_eq!(opts.sample_rate, 16000);
        assert_eq!(opts.channels, 1);
        assert!(opts.normalize);
        assert!(opts.remove_silence);
    }

    #[test]
    fn whisper_options_produce_one_af_flag_with_both_filters() {
        let options = AudioProcessingOptions::for_whisper();
        let args = convert_args(
            Path::new("input.wav"),
            Path::new("output.wav"),
            AudioFormat::Wav,
            &options,
        )
        .unwrap();
        let af_positions: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| arg.as_str() == "-af")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(af_positions.len(), 1, "exactly one -af flag: {args:?}");
        let chain = &args[af_positions[0] + 1];
        assert!(chain.contains("loudnorm=I=-16:TP=-1.5:LRA=11"), "{chain}");
        assert!(chain.contains("silenceremove="), "{chain}");
        let loudnorm_at = chain.find("loudnorm").unwrap();
        let silence_at = chain.find("silenceremove").unwrap();
        assert!(loudnorm_at < silence_at, "documented filter order: {chain}");
        assert!(chain.contains(','), "filters must be comma-joined: {chain}");
    }

    #[test]
    fn normalize_only_and_silence_only_also_emit_single_filter() {
        let normalize_only = AudioProcessingOptions {
            remove_silence: false,
            ..Default::default()
        };
        let chain = build_filter_chain(&normalize_only).unwrap();
        assert_eq!(chain, "loudnorm=I=-16:TP=-1.5:LRA=11");

        let silence_only = AudioProcessingOptions {
            normalize: false,
            remove_silence: true,
            ..Default::default()
        };
        let chain = build_filter_chain(&silence_only).unwrap();
        assert!(chain.starts_with("silenceremove="));
        assert!(!chain.contains("loudnorm"));

        let neither = AudioProcessingOptions {
            normalize: false,
            remove_silence: false,
            ..Default::default()
        };
        assert_eq!(build_filter_chain(&neither), None);
        let args = convert_args(
            Path::new("a.wav"),
            Path::new("b.wav"),
            AudioFormat::Wav,
            &neither,
        )
        .unwrap();
        assert!(!args.iter().any(|arg| arg == "-af"));
    }

    #[test]
    fn invalid_options_are_rejected_before_spawning() {
        let bad_rate = AudioProcessingOptions {
            sample_rate: 10,
            ..Default::default()
        };
        assert!(bad_rate.validate().is_err());

        let bad_channels = AudioProcessingOptions {
            channels: 6,
            ..Default::default()
        };
        assert!(bad_channels.validate().is_err());

        let bad_trim = AudioProcessingOptions {
            trim_start: Some(10.0),
            trim_end: Some(5.0),
            ..Default::default()
        };
        assert!(bad_trim.validate().is_err());

        let negative = AudioProcessingOptions {
            trim_start: Some(-1.0),
            ..Default::default()
        };
        assert!(negative.validate().is_err());
    }

    #[test]
    fn trim_flags_encode_duration_between_start_and_end() {
        let options = AudioProcessingOptions {
            trim_start: Some(1.5),
            trim_end: Some(4.0),
            ..Default::default()
        };
        let args = convert_args(
            Path::new("in.wav"),
            Path::new("out.wav"),
            AudioFormat::Wav,
            &options,
        )
        .unwrap();
        let ss = args.iter().position(|arg| arg == "-ss").unwrap();
        assert_eq!(args[ss + 1], "1.5");
        let t = args.iter().position(|arg| arg == "-t").unwrap();
        assert_eq!(args[t + 1], "2.5");
    }
}
