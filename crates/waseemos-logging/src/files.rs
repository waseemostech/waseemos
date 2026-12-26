use std::path::Path;
use tracing_appender::rolling::{RollingFileAppender, Rotation};

/// Create private operational-log storage. Existing directories keep their ACLs.
pub fn daily_writer(directory: &Path) -> Result<RollingFileAppender, std::io::Error> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("waseemos")
        .filename_suffix("jsonl")
        .max_log_files(7)
        .build(directory)
        .map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::prelude::*;

    #[test]
    fn persists_correlated_json_error_events() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_writer(daily_writer(&logs).unwrap())
                .with_ansi(false)
                .json(),
        );
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("http_request", request_id = "test-request");
            let _entered = span.enter();
            tracing::error!(status = 500, "Request failed");
        });
        let files = std::fs::read_dir(&logs)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), 1);
        let content = std::fs::read_to_string(files[0].path()).unwrap();
        let event: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(event["level"], "ERROR");
        assert_eq!(event["fields"]["status"], 500);
        assert_eq!(event["span"]["request_id"], "test-request");
    }

    #[test]
    fn refuses_a_file_as_log_directory() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("occupied");
        std::fs::write(&path, "keep").unwrap();
        assert!(daily_writer(&path).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "keep");
    }
}
