use anyhow::{ensure, Context};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::{timeout, Duration},
};

const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_STATUS_LINE_BYTES: u64 = 128;

pub(super) async fn check(port: u16) -> anyhow::Result<()> {
    timeout(HEALTHCHECK_TIMEOUT, check_http_health(port))
        .await
        .context("Gateway health check timed out")??;
    Ok(())
}

async fn check_http_health(port: u16) -> anyhow::Result<()> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .with_context(|| format!("Unable to connect to local gateway on port {port}"))?;
    stream
        .write_all(
            format!(
                "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .context("Unable to request gateway health")?;

    let reader = BufReader::new(stream);
    let mut status_line = String::with_capacity(32);
    let bytes_read = reader
        .take(MAX_STATUS_LINE_BYTES)
        .read_line(&mut status_line)
        .await
        .context("Unable to read gateway health response")?;
    ensure!(
        bytes_read > 0 && status_line.ends_with('\n'),
        "Gateway returned an incomplete HTTP status line"
    );
    let mut fields = status_line.split_ascii_whitespace();
    let protocol = fields.next().unwrap_or_default();
    let status = fields.next().unwrap_or_default();
    ensure!(
        matches!(protocol, "HTTP/1.0" | "HTTP/1.1") && status == "200",
        "Gateway health endpoint returned an unhealthy response"
    );
    Ok(())
}
