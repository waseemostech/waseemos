//! Actual codecs and filesystem access boundaries. No live vision model is simulated.
use base64::Engine;
use serde_json::json;
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{
    image_input::{self, ImageInput},
    runtime::GatewayState,
};

#[tokio::test]
async fn workspace_preview_uses_actual_pixels_and_rejects_outside_paths() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    std::fs::create_dir_all(root.join("folder")).unwrap();
    std::fs::write(root.join("folder/notes.txt"), "actual file payload اردو").unwrap();
    std::fs::write(
        directory.path().join("outside.txt"),
        "outside-sensitive-payload",
    )
    .unwrap();
    let image = image::RgbImage::from_pixel(32, 20, image::Rgb([205, 29, 15]));
    image.save(root.join("actual.png")).unwrap();
    let mut config = WaseemosConfig::default();
    config.agents.defaults.workspace = root.to_string_lossy().into();
    let state = GatewayState::new(config, directory.path().join("data"))
        .await
        .unwrap();
    let list = state
        .files_rpc("files.list", &json!({"path":""}))
        .await
        .unwrap();
    assert!(list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == "actual.png"));
    let text = state
        .files_rpc("files.read", &json!({"path":"folder/notes.txt"}))
        .await
        .unwrap();
    assert_eq!(text["text"], "actual file payload اردو");
    let preview = state
        .files_rpc("files.read", &json!({"path":"actual.png"}))
        .await
        .unwrap();
    assert_eq!(preview["width"], 32);
    assert_eq!(preview["height"], 20);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(preview["base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        image::guess_format(&bytes).unwrap(),
        image::ImageFormat::Jpeg
    );
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (32, 20));
    assert!(state
        .files_rpc("files.read", &json!({"path":"../outside.txt"}))
        .await
        .is_err());
    assert!(state
        .files_rpc("files.list", &json!({"path":".."}))
        .await
        .is_err());
    image_input::validate(&[ImageInput {
        base64: preview["base64"].as_str().unwrap().into(),
        media_type: "image/jpeg".into(),
    }])
    .unwrap();
}

#[test]
fn invalid_and_misdeclared_image_input_is_rejected_before_inference() {
    assert!(image_input::validate(&[ImageInput {
        base64: "not-base64!".into(),
        media_type: "image/jpeg".into()
    }])
    .is_err());
    assert!(image_input::validate(&[ImageInput {
        base64: base64::engine::general_purpose::STANDARD.encode(b"not image pixels"),
        media_type: "image/png".into()
    }])
    .is_err());
    assert!(image_input::validate(&[ImageInput {
        base64: String::new(),
        media_type: "image/svg+xml".into()
    }])
    .is_err());
    let too_large = ImageInput {
        base64: "a".repeat(1024 * 1024 + 1),
        media_type: "image/jpeg".into(),
    };
    assert!(image_input::validate(&[too_large]).is_err());
}
