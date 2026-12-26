//! Incremental SSE framing. Transport chunk boundaries may split UTF-8 and line endings.
use bytes::{Bytes, BytesMut};
use futures_util::Stream;
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use waseemos_types::WaseemError;
const MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;
#[derive(Debug, Clone, Default)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
    pub retry: Option<u64>,
}
pub struct SseStream<S> {
    inner: S,
    buffer: BytesMut,
    current: SseEvent,
    has_data: bool,
    skip_lf: bool,
    last_id: Option<String>,
    ended: bool,
}
impl<S> SseStream<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            buffer: BytesMut::new(),
            current: Default::default(),
            has_data: false,
            skip_lf: false,
            last_id: None,
            ended: false,
        }
    }
    fn parse(&mut self) -> Result<Option<SseEvent>, WaseemError> {
        loop {
            if self.skip_lf {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                if self.buffer[0] == b'\n' {
                    let _ = self.buffer.split_to(1);
                }
                self.skip_lf = false;
            }
            let Some(end) = self.buffer.iter().position(|b| *b == b'\r' || *b == b'\n') else {
                return Ok(None);
            };
            let line = self.buffer.split_to(end + 1);
            self.skip_lf = line[end] == b'\r';
            let line = std::str::from_utf8(&line[..end])
                .map_err(|e| protocol_error(format!("Invalid UTF-8: {e}")))?;
            if line.is_empty() {
                let mut event = std::mem::take(&mut self.current);
                if std::mem::take(&mut self.has_data) {
                    event.data.pop();
                    event.id = self.last_id.clone();
                    return Ok(Some(event));
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "data" => {
                    self.has_data = true;
                    self.current.data.push_str(value);
                    self.current.data.push('\n');
                }
                "event" => self.current.event = Some(value.into()),
                "id" if !value.contains('\0') => self.last_id = Some(value.into()),
                "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                    self.current.retry = value.parse().ok()
                }
                _ => {}
            }
            if self.current.data.len() > MAX_EVENT_BYTES {
                return Err(protocol_error("Event exceeds size limit".into()));
            }
        }
    }
}
impl<S> Stream for SseStream<S>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    type Item = Result<SseEvent, WaseemError>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.ended {
            return Poll::Ready(None);
        }
        loop {
            match self.parse() {
                Ok(Some(event)) => return Poll::Ready(Some(Ok(event))),
                Err(e) => {
                    self.ended = true;
                    return Poll::Ready(Some(Err(e)));
                }
                Ok(None) => {}
            }
            if self.buffer.len() > MAX_EVENT_BYTES {
                self.ended = true;
                return Poll::Ready(Some(Err(protocol_error("Line exceeds size limit".into()))));
            }
            match Pin::new(&mut self.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => self.buffer.extend_from_slice(&bytes),
                Poll::Ready(Some(Err(e))) => {
                    self.ended = true;
                    return Poll::Ready(Some(Err(protocol_error(e.without_url().to_string()))));
                }
                Poll::Ready(None) => {
                    self.ended = true;
                    return Poll::Ready(None);
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
fn protocol_error(message: String) -> WaseemError {
    WaseemError::Provider {
        provider: "sse".into(),
        message,
    }
}
pub fn parse_sse<S>(stream: S) -> SseStream<S>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    SseStream::new(stream)
}
#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    #[tokio::test]
    async fn preserves_spaces_unicode_and_split_crlf() {
        let input = "id: 7\r\nevent: token\r\ndata:  اردو🙂  \r\ndata: second\r\n\r\ndata:\r\n\r\n";
        let bytes = input
            .as_bytes()
            .iter()
            .map(|b| Ok(Bytes::copy_from_slice(&[*b])))
            .collect::<Vec<_>>();
        let events = parse_sse(futures_util::stream::iter(bytes))
            .collect::<Vec<_>>()
            .await;
        assert_eq!(events.len(), 2);
        let first = events[0].as_ref().unwrap();
        assert_eq!(first.data, " اردو🙂  \nsecond");
        assert_eq!(first.id.as_deref(), Some("7"));
        assert_eq!(events[1].as_ref().unwrap().data, "");
    }
    #[tokio::test]
    async fn comments_and_unterminated_events_are_not_dispatched() {
        let chunks = vec![Ok(Bytes::from_static(
            b": hello\n\nevent: ping\n\ndata: unfinished",
        ))];
        assert!(parse_sse(futures_util::stream::iter(chunks))
            .next()
            .await
            .is_none());
    }
}
