//! Opt-in live/external transcription tests (`W-P1-07`).
//!
//! These are `#[ignore]` because they require external prerequisites (network
//! access plus a real API key, or a local whisper.cpp installation and a real
//! speech recording). They are never part of the default offline gate; run
//! them explicitly with `cargo test -p waseemos-media --test live_transcription -- --ignored`.
//!
//! - `live_hosted_transcription_recognizes_known_words` requires
//!   `OPENAI_API_KEY`: it synthesizes real speech through the OpenAI TTS
//!   endpoint (`/v1/audio/speech`), transcribes it with
//!   [`TranscriptionService`] and asserts the transcript contains the known
//!   words (a real semantic check, not just HTTP 200).
//! - `live_local_whisper_transcribes_real_speech` requires
//!   `WASEEMOS_TEST_WHISPER_BIN`, `WASEEMOS_TEST_WHISPER_MODEL` and
//!   `WASEEMOS_TEST_SPEECH_WAV` (a real speech recording containing known
//!   words) and asserts the local transcript is non-empty and matches an
//!   expected phrase from `WASEEMOS_TEST_SPEECH_EXPECT`.

use std::time::Duration;
use waseemos_media::{
    LocalTranscription, OpenAiTranscriptionModel, TranscriptionService, WhisperConfig,
};

#[tokio::test]
#[ignore = "requires OPENAI_API_KEY and live network access (W-P2-06 live matrix)"]
async fn live_hosted_transcription_recognizes_known_words() {
    let api_key = std::env::var("OPENAI_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .expect("OPENAI_API_KEY must be set for the live transcription test");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let phrase = "The quick brown fox jumps over the lazy dog";
    let speech = client
        .post("https://api.openai.com/v1/audio/speech")
        .header("Authorization", format!("Bearer {api_key}"))
        .json(&serde_json::json!({
            "model": "tts-1",
            "voice": "alloy",
            "input": phrase,
            "response_format": "wav"
        }))
        .send()
        .await
        .expect("TTS request must be sent");
    let status = speech.status();
    assert!(status.is_success(), "TTS request failed with {status}");
    let wav_bytes = speech.bytes().await.expect("TTS audio body");

    let dir = tempfile::tempdir().unwrap();
    let wav_path = dir.path().join("speech.wav");
    std::fs::write(&wav_path, &wav_bytes).unwrap();

    let service = TranscriptionService::new(WhisperConfig {
        api_key,
        model: OpenAiTranscriptionModel::Whisper1,
        language: Some("en".into()),
        ..Default::default()
    })
    .unwrap();
    let response = service
        .transcribe(&wav_path)
        .await
        .expect("live transcription must succeed");
    let transcript = response.text.to_ascii_lowercase();
    assert!(
        transcript.contains("quick brown fox") && transcript.contains("lazy dog"),
        "transcript must contain the known words from the synthesized speech, got: {}",
        response.text
    );

    let detailed = service
        .transcribe_detailed(&wav_path)
        .await
        .expect("live detailed transcription must succeed");
    assert!(!detailed.text.trim().is_empty());
    if let Some(words) = &detailed.words {
        assert!(!words.is_empty());
        assert!(words.iter().all(|word| word.end >= word.start));
    }
}

#[tokio::test]
#[ignore = "requires a real whisper.cpp binary, a ggml model file and a speech WAV (W-P2-06 live matrix)"]
async fn live_local_whisper_transcribes_real_speech() {
    let bin = std::env::var("WASEEMOS_TEST_WHISPER_BIN")
        .expect("WASEEMOS_TEST_WHISPER_BIN must point to a real whisper.cpp executable");
    let model = std::env::var("WASEEMOS_TEST_WHISPER_MODEL")
        .expect("WASEEMOS_TEST_WHISPER_MODEL must point to a real ggml .bin/.gguf model");
    let speech = std::env::var("WASEEMOS_TEST_SPEECH_WAV")
        .expect("WASEEMOS_TEST_SPEECH_WAV must point to a real speech recording");
    let expected = std::env::var("WASEEMOS_TEST_SPEECH_EXPECT")
        .expect("WASEEMOS_TEST_SPEECH_EXPECT must contain the expected phrase");
    let local =
        LocalTranscription::new(bin, model, 600).expect("local whisper config must be valid");
    let text = local
        .transcribe(&speech, Some("en"))
        .await
        .expect("local whisper must produce a transcript");
    let lower = text.to_ascii_lowercase();
    for word in expected.split_whitespace() {
        assert!(
            lower.contains(&word.to_ascii_lowercase()),
            "local transcript must contain expected word '{word}', got: {text}"
        );
    }
}
