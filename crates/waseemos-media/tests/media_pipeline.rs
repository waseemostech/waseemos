//! Real FFmpeg/ffprobe media pipeline tests for `W-P1-07` (Option B).
//!
//! These tests require real `ffmpeg` and `ffprobe` binaries. They resolve them
//! from `WASEEMOS_TEST_FFMPEG` / `WASEEMOS_TEST_FFPROBE` when set, otherwise
//! from `PATH`, and fail loudly with an actionable message when the
//! prerequisite is missing (no silent skip, no simulation).
//!
//! Fake `ffmpeg` scripts used by the timeout/failure tests are test-only
//! process fixtures that exercise real subprocess handling (spawn, timeout,
//! tree kill, bounded stderr capture).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use waseemos_media::{
    run_with_timeout, AudioError, AudioFormat, AudioProcessingOptions, AudioProcessor,
    MediaBinaries, VideoExtractOptions, VideoInfo, VideoProcessor,
};

async fn require_binaries() -> MediaBinaries {
    let ffmpeg = std::env::var("WASEEMOS_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string());
    let ffprobe = std::env::var("WASEEMOS_TEST_FFPROBE").unwrap_or_else(|_| "ffprobe".to_string());
    if let Err(error) = waseemos_media::probe_tool_version(&ffmpeg).await {
        panic!(
            "W-P1-07 real media pipeline tests require ffmpeg and ffprobe (set WASEEMOS_TEST_FFMPEG / WASEEMOS_TEST_FFPROBE or install FFmpeg on PATH): {error}"
        );
    }
    if let Err(error) = waseemos_media::probe_tool_version(&ffprobe).await {
        panic!(
            "W-P1-07 real media pipeline tests require ffprobe (set WASEEMOS_TEST_FFPROBE or install FFmpeg on PATH): {error}"
        );
    }
    MediaBinaries {
        ffmpeg,
        ffprobe,
        timeout: Duration::from_secs(120),
    }
}

async fn run_fixture(program: &str, args: &[&str]) {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let output = run_with_timeout(program, &owned, Duration::from_secs(90))
        .await
        .unwrap_or_else(|error| panic!("fixture command {program} {args:?} failed: {error}"));
    let _ = output;
}

async fn generate_tone(bins: &MediaBinaries, output: &Path, seconds: f64) {
    let duration = format!("{seconds}");
    run_fixture(
        &bins.ffmpeg,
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
            &output.to_string_lossy(),
        ],
    )
    .await;
}

async fn generate_av_video(bins: &MediaBinaries, output: &Path, seconds: f64) {
    let duration = format!("{seconds}");
    run_fixture(
        &bins.ffmpeg,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=size=320x240:rate=30:duration={duration}"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:duration={duration}"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-y",
            &output.to_string_lossy(),
        ],
    )
    .await;
}

async fn generate_silent_video(bins: &MediaBinaries, output: &Path, seconds: f64) {
    let duration = format!("{seconds}");
    run_fixture(
        &bins.ffmpeg,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=size=320x240:rate=30:duration={duration}"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-y",
            &output.to_string_lossy(),
        ],
    )
    .await;
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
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

fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist must run");
        let text = String::from_utf8_lossy(&output.stdout);
        text.contains(&pid.to_string())
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

#[tokio::test]
async fn whisper_preprocessing_combines_filters_and_removes_leading_silence() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("tone.wav");
    let output = dir.path().join("tone-whisper.wav");
    generate_tone(&bins, &input, 3.0).await;

    let processor = AudioProcessor::with_binaries(bins.clone());
    processor
        .convert(
            &input,
            &output,
            AudioFormat::Wav,
            AudioProcessingOptions::for_whisper(),
        )
        .await
        .expect("for_whisper preprocessing must succeed");
    assert!(output.exists());
    let info = processor.get_info(&output).await.unwrap();
    assert!(info.duration_secs > 1.0, "duration {}", info.duration_secs);
    assert_eq!(info.sample_rate_hz, 16000);
    assert_eq!(info.channels, 1);
    assert!(info.is_whisper_optimal());

    // Leading silence removal: 2s of silence followed by 2s of tone must get
    // shorter than the ~4s input when silenceremove is active (the second
    // filter in the combined chain).
    let lead_in = dir.path().join("lead-silence.wav");
    run_fixture(
        &bins.ffmpeg,
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-t",
            "2",
            "-i",
            "anullsrc=r=44100:cl=mono",
            "-f",
            "lavfi",
            "-t",
            "2",
            "-i",
            "sine=frequency=1000:sample_rate=44100",
            "-filter_complex",
            "[0:a][1:a]concat=n=2:v=0:a=1[a]",
            "-map",
            "[a]",
            "-y",
            &lead_in.to_string_lossy(),
        ],
    )
    .await;
    let before = processor.get_info(&lead_in).await.unwrap();
    assert!(
        before.duration_secs > 3.5,
        "fixture duration {}",
        before.duration_secs
    );
    let lead_out = dir.path().join("lead-whisper.wav");
    processor
        .convert(
            &lead_in,
            &lead_out,
            AudioFormat::Wav,
            AudioProcessingOptions::for_whisper(),
        )
        .await
        .unwrap();
    let after = processor.get_info(&lead_out).await.unwrap();
    assert!(
        after.duration_secs < 3.0 && after.duration_secs > 1.0,
        "silenceremove must strip the 2s leading silence: before={} after={}",
        before.duration_secs,
        after.duration_secs
    );
}

#[tokio::test]
async fn split_into_chunks_ignores_stale_files_and_cleans_up() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("six-seconds.wav");
    generate_tone(&bins, &input, 6.0).await;

    let output_dir = dir.path().join("chunks-out");
    std::fs::create_dir_all(&output_dir).unwrap();
    let stale_a = output_dir.join("chunk_000.wav");
    let stale_b = output_dir.join("chunk_001.wav");
    std::fs::write(&stale_a, b"stale-from-previous-run").unwrap();
    std::fs::write(&stale_b, b"stale-from-previous-run").unwrap();

    let processor = AudioProcessor::with_binaries(bins.clone());
    let chunks = processor
        .split_into_chunks(&input, &output_dir, 2, AudioFormat::Wav)
        .await
        .expect("splitting real audio must succeed");

    assert!(
        chunks.len() >= 2,
        "6s audio split into 2s chunks must yield at least 2 chunks, got {}",
        chunks.len()
    );
    assert_ne!(chunks.dir(), output_dir.as_path());
    for chunk in chunks.paths() {
        assert!(chunk.starts_with(chunks.dir()), "{chunk:?}");
        assert_ne!(chunk, &stale_a);
        assert_ne!(chunk, &stale_b);
        assert!(chunk.exists());
        assert!(std::fs::metadata(chunk).unwrap().len() > 0);
    }
    // Stale files in the caller directory are untouched and never returned.
    assert_eq!(std::fs::read(&stale_a).unwrap(), b"stale-from-previous-run");
    assert_eq!(std::fs::read(&stale_b).unwrap(), b"stale-from-previous-run");

    let unique_dir = chunks.dir().to_path_buf();
    drop(chunks);
    assert!(
        !unique_dir.exists(),
        "unique chunk directory must be removed on drop: {}",
        unique_dir.display()
    );
    assert!(stale_a.exists());
}

#[tokio::test]
async fn summary_keeps_audio_and_video_in_sync_at_8x_and_4x() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("av-4s.mp4");
    generate_av_video(&bins, &input, 4.0).await;
    let processor = VideoProcessor::with_binaries(bins.clone());
    let source = processor.get_info(&input).await.unwrap();
    assert!(source.has_audio());
    assert!(
        (source.duration_secs() - 4.0).abs() < 0.4,
        "{}",
        source.duration_secs()
    );

    for (speed, target) in [(8.0_f64, 0.5_f64), (4.0, 1.0)] {
        let output = dir.path().join(format!("sped-{speed}x.mp4"));
        processor
            .create_summary(&input, &output, target)
            .await
            .unwrap_or_else(|error| panic!("summary at {speed}x failed: {error}"));
        let info = processor.get_info(&output).await.unwrap();
        let video = info.video_duration_secs().expect("video stream duration");
        let audio = info.audio_duration_secs().expect("audio stream duration");
        assert!(
            (video - target).abs() <= 0.25,
            "{speed}x: video duration {video} should be near {target}"
        );
        assert!(
            (video - audio).abs() <= 0.2,
            "{speed}x: audio {audio} and video {video} must stay in sync (chained atempo, not clamped at 2x)"
        );
    }
}

#[tokio::test]
async fn summary_handles_silent_video_without_audio_stream() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("silent-4s.mp4");
    generate_silent_video(&bins, &input, 4.0).await;
    let processor = VideoProcessor::with_binaries(bins.clone());
    let source = processor.get_info(&input).await.unwrap();
    assert!(!source.has_audio());

    let output = dir.path().join("silent-sped.mp4");
    processor
        .create_summary(&input, &output, 0.5)
        .await
        .expect("silent video summary must succeed without an audio branch");
    let info = processor.get_info(&output).await.unwrap();
    assert!(!info.has_audio());
    let video = info.video_duration_secs().expect("video duration");
    assert!((video - 0.5).abs() <= 0.25, "video duration {video}");
}

#[tokio::test]
async fn extract_frames_writes_unique_frames_and_copies_out() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("av.mp4");
    generate_av_video(&bins, &input, 3.0).await;
    let output_dir = dir.path().join("frames");
    let processor = VideoProcessor::with_binaries(bins.clone());

    let frames = processor
        .extract_frames(
            &input,
            &output_dir,
            VideoExtractOptions {
                num_frames: 3,
                ..Default::default()
            },
        )
        .await
        .expect("frame extraction must succeed");
    assert_eq!(frames.len(), 3);
    assert_ne!(frames.dir(), output_dir.as_path());
    for frame in frames.paths() {
        assert!(frame.exists());
        assert!(std::fs::metadata(frame).unwrap().len() > 0);
    }

    let dest = dir.path().join("copied-frames");
    let copied = frames.copy_into(&dest).unwrap();
    assert_eq!(copied.len(), 3);
    for frame in &copied {
        assert!(frame.starts_with(&dest));
        assert!(frame.exists());
    }
    let unique_dir = frames.dir().to_path_buf();
    drop(frames);
    assert!(
        !unique_dir.exists(),
        "unique frame directory must be removed on drop"
    );
}

#[tokio::test]
async fn timeout_kills_slow_fake_ffmpeg_script_and_reports_timeout() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let script = write_script(
        dir.path(),
        "fake-ffmpeg.cmd",
        "@echo off\r\npowershell -NoProfile -Command \"$PID | Out-File -Encoding ascii '%~dp0pid.txt'; Start-Sleep -Seconds 60; 'done' | Out-File -Encoding ascii '%~dp0done.txt'\"\r\n",
    );
    #[cfg(unix)]
    let script = write_script(
        dir.path(),
        "fake-ffmpeg.sh",
        "#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\necho $$ > \"$DIR/pid.txt\"\nsleep 60\necho done > \"$DIR/done.txt\"\n",
    );

    let input = dir.path().join("input.wav");
    let output = dir.path().join("output.wav");
    std::fs::write(&input, b"fixture input").unwrap();
    let bins = MediaBinaries {
        ffmpeg: script.to_string_lossy().into_owned(),
        ffprobe: "ffprobe".to_string(),
        timeout: Duration::from_secs(3),
    };
    let processor = AudioProcessor::with_binaries(bins);
    let started = Instant::now();
    let error = processor
        .convert(
            &input,
            &output,
            AudioFormat::Wav,
            AudioProcessingOptions::default(),
        )
        .await
        .expect_err("sleeping fake ffmpeg must time out");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(15),
        "timeout must abort quickly, took {elapsed:?}"
    );
    assert!(matches!(error, AudioError::Timeout(3)), "{error}");
    assert!(error.to_string().contains("timed out"), "{error}");

    let pid_file = dir.path().join("pid.txt");
    let mut pid = None;
    for _ in 0..50 {
        if let Ok(text) = std::fs::read_to_string(&pid_file) {
            if let Ok(value) = text.trim().parse::<u32>() {
                pid = Some(value);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let pid = pid.expect("fake ffmpeg script must have recorded its PID before the timeout");
    let mut alive = true;
    for _ in 0..30 {
        alive = process_alive(pid);
        if !alive {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!alive, "timed-out child process {pid} must be killed");
    assert!(
        !dir.path().join("done.txt").exists(),
        "timed-out child must never complete its work"
    );
}

#[tokio::test]
async fn failing_fake_ffmpeg_surfaces_bounded_stderr_tail() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let script = write_script(
        dir.path(),
        "fail-ffmpeg.cmd",
        "@echo off\r\necho specific-ffmpeg-marker-failure 1>&2\r\nexit /B 1\r\n",
    );
    #[cfg(unix)]
    let script = write_script(
        dir.path(),
        "fail-ffmpeg.sh",
        "#!/bin/sh\necho specific-ffmpeg-marker-failure >&2\nexit 1\n",
    );
    let input = dir.path().join("input.wav");
    let output = dir.path().join("output.wav");
    std::fs::write(&input, b"fixture input").unwrap();
    let bins = MediaBinaries {
        ffmpeg: script.to_string_lossy().into_owned(),
        ffprobe: "ffprobe".to_string(),
        timeout: Duration::from_secs(30),
    };
    let error = AudioProcessor::with_binaries(bins)
        .convert(
            &input,
            &output,
            AudioFormat::Wav,
            AudioProcessingOptions::default(),
        )
        .await
        .expect_err("non-zero fake ffmpeg must fail");
    let text = error.to_string();
    assert!(text.contains("specific-ffmpeg-marker-failure"), "{text}");
    assert!(text.contains("exited with"), "{text}");

    // Large stderr output is truncated to the bounded tail, keeping the
    // actionable end of the message.
    let filler = "A".repeat(6000);
    #[cfg(windows)]
    let noisy = write_script(
        dir.path(),
        "noisy-ffmpeg.cmd",
        &format!(
            "@echo off\r\n(echo {filler}& echo marker-at-the-tail-4242) 1>&2\r\nexit /B 2\r\n"
        ),
    );
    #[cfg(unix)]
    let noisy = write_script(
        dir.path(),
        "noisy-ffmpeg.sh",
        &format!("#!/bin/sh\necho '{filler}' >&2\necho marker-at-the-tail-4242 >&2\nexit 2\n"),
    );
    let noisy_bins = MediaBinaries {
        ffmpeg: noisy.to_string_lossy().into_owned(),
        ffprobe: "ffprobe".to_string(),
        timeout: Duration::from_secs(30),
    };
    let noisy_error = AudioProcessor::with_binaries(noisy_bins)
        .convert(
            &input,
            &output,
            AudioFormat::Wav,
            AudioProcessingOptions::default(),
        )
        .await
        .expect_err("noisy fake ffmpeg must fail");
    let noisy_text = noisy_error.to_string();
    assert!(
        noisy_text.contains("marker-at-the-tail-4242"),
        "{noisy_text}"
    );
    assert!(
        noisy_text.len() < 6000,
        "stderr tail must stay bounded (got {} bytes)",
        noisy_text.len()
    );
}

#[tokio::test]
async fn ffprobe_failure_includes_stderr_detail() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken.wav");
    std::fs::write(&broken, b"this is definitely not an audio file").unwrap();
    let processor = AudioProcessor::with_binaries(bins);
    let error = processor
        .get_info(&broken)
        .await
        .expect_err("ffprobe must reject a non-audio file");
    let text = error.to_string().to_lowercase();
    assert!(
        text.contains("invalid data")
            || text.contains("moov atom")
            || text.contains("could not find codec"),
        "ffprobe stderr detail must be surfaced, got: {text}"
    );
}

#[tokio::test]
async fn real_ffprobe_json_without_bit_rate_deserializes() {
    let bins = require_binaries().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("tone.wav");
    generate_tone(&bins, &input, 1.0).await;
    let args = vec![
        "-v".to_string(),
        "error".to_string(),
        "-show_entries".to_string(),
        "format=duration,size:stream=codec_type,width,height,r_frame_rate,duration".to_string(),
        "-of".to_string(),
        "json".to_string(),
        input.to_string_lossy().into_owned(),
    ];
    let output = run_with_timeout(&bins.ffprobe, &args, Duration::from_secs(30))
        .await
        .expect("ffprobe must inspect the generated wav");
    let info: VideoInfo = serde_json::from_slice(&output.stdout)
        .expect("real ffprobe JSON without bit_rate must deserialize");
    assert!(info.duration_secs() > 0.0);
    assert_eq!(info.format.bit_rate, None);
    assert!(info.audio_stream().is_some());
    assert!(info.has_audio());
}
