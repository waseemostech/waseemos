//! Native macOS Messages integration using AppleScript (`on run argv`) and
//! read-only SQLite polling of `~/Library/Messages/chat.db` (`W-P1-12`).
//!
//! - Supports DM and group conversations (`chat` / `chat_message_join` / `chat_handle_join`).
//! - Decodes `NSAttributedString` `streamtyped` `attributedBody` blobs when `text` is NULL,
//!   with bounded size limits and surfaced skip counters when a blob cannot be decoded.
//! - Rejects outbound media attachments (`ChannelKind::Imessage::supports_media()` is `false`).
//! - Never falls back to a private DM when replying to a group chat.
use crate::Channel;
use async_trait::async_trait;
use serde_json::json;
use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{process::Command, sync::mpsc, task::JoinHandle};
use waseemos_config::schema::IMessageConfig;
use waseemos_types::{
    channel::{ChannelEvent, ChannelEventKind, ChannelKind, OutboundMessage},
    WaseemError,
};

/// Maximum `attributedBody` blob size accepted for decoding (1 MiB).
pub const MAX_ATTRIBUTED_BODY_BYTES: usize = 1024 * 1024;
/// Maximum stderr bytes included in AppleScript error messages.
const MAX_STDERR_BYTES: usize = 4096;

/// Determine whether a Messages target refers to a group chat rather than a DM buddy.
/// macOS Messages group GUIDs carry `;+;` (for example `iMessage;+;chat1234567890`)
/// or use the legacy `chat<digits>` identifier format.
pub fn is_group_target(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.contains(";+;") {
        return true;
    }
    trimmed
        .strip_prefix("chat")
        .is_some_and(|rest| rest.len() >= 4 && rest.chars().all(|c| c.is_ascii_digit()))
}

/// Build `osascript` arguments using `on run argv` so target and message text are
/// never interpolated into AppleScript source code.
pub fn build_applescript_args(target: &str, message: &str, target_is_group: bool) -> Vec<OsString> {
    let script = if target_is_group {
        r#"on run argv
    tell application "Messages"
        set targetChat to chat id (item 1 of argv)
        send (item 2 of argv) to targetChat
    end tell
end run"#
    } else {
        r#"on run argv
    tell application "Messages"
        set serviceRef to first service whose service type = iMessage
        set recipientRef to buddy (item 1 of argv) of serviceRef
        send (item 2 of argv) to recipientRef
    end tell
end run"#
    };
    vec![
        OsString::from("-e"),
        OsString::from(script),
        OsString::from("--"),
        OsString::from(target),
        OsString::from(message),
    ]
}

/// Decode plain UTF-8 text from an Apple `NSAttributedString` `streamtyped`
/// (`attributedBody`) binary blob. Enforces strict header, length, and UTF-8
/// checks and rejects oversized or malformed streams without panicking.
pub fn decode_attributed_body(blob: &[u8]) -> Result<String, WaseemError> {
    if blob.len() > MAX_ATTRIBUTED_BODY_BYTES {
        return Err(WaseemError::channel(
            "imessage",
            format!(
                "attributedBody exceeds {MAX_ATTRIBUTED_BODY_BYTES}-byte limit ({} bytes)",
                blob.len()
            ),
        ));
    }
    // Validate the typedstream signature: leading version byte 0x04 followed by
    // length-prefixed ASCII "streamtyped" (0x0b "streamtyped").
    const HEADER: &[u8] = b"\x04\x0bstreamtyped";
    if !blob.starts_with(HEADER) {
        return Err(WaseemError::channel(
            "imessage",
            "Unsupported attributedBody format: missing streamtyped header".into(),
        ));
    }
    // Locate the NSString/NSMutableString class token followed by the typedstream
    // '+' (0x2b) string tag and its compact length prefix:
    //   b < 0x81 => length = b
    //   0x81     => u16 LE
    //   0x82     => u32 LE
    //   0x83     => u64 LE
    let mut search_from = HEADER.len();
    for marker in [b"NSString".as_slice(), b"NSMutableString".as_slice()] {
        while let Some(rel) = find_subslice(&blob[search_from..], marker) {
            let after_marker = search_from + rel + marker.len();
            // Skip typedstream class metadata bytes (typically 5 bytes up to 0x2b '+')
            // within a bounded window so we do not wander into arbitrary payload bytes.
            let window_end = (after_marker + 16).min(blob.len());
            if let Some(plus_rel) = blob[after_marker..window_end]
                .iter()
                .position(|&b| b == 0x2b)
            {
                let len_pos = after_marker + plus_rel + 1;
                if let Some((len, text_start)) = read_typedstream_length(blob, len_pos) {
                    if len > MAX_ATTRIBUTED_BODY_BYTES {
                        return Err(WaseemError::channel(
                            "imessage",
                            "attributedBody string length exceeds limit".into(),
                        ));
                    }
                    let text_end = text_start.checked_add(len).ok_or_else(|| {
                        WaseemError::channel("imessage", "attributedBody length overflow".into())
                    })?;
                    if text_end <= blob.len() {
                        let text =
                            std::str::from_utf8(&blob[text_start..text_end]).map_err(|_| {
                                WaseemError::channel(
                                    "imessage",
                                    "attributedBody string is not valid UTF-8".into(),
                                )
                            })?;
                        return Ok(text.to_owned());
                    }
                }
            }
            search_from = after_marker;
            if search_from >= blob.len() {
                break;
            }
        }
        search_from = HEADER.len();
    }
    Err(WaseemError::channel(
        "imessage",
        "Could not locate NSString UTF-8 payload in attributedBody".into(),
    ))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn read_typedstream_length(blob: &[u8], pos: usize) -> Option<(usize, usize)> {
    let tag = *blob.get(pos)?;
    match tag {
        0..=0x80 => Some((usize::from(tag), pos + 1)),
        0x81 => {
            let bytes: [u8; 2] = blob.get(pos + 1..pos + 3)?.try_into().ok()?;
            Some((usize::from(u16::from_le_bytes(bytes)), pos + 3))
        }
        0x82 => {
            let bytes: [u8; 4] = blob.get(pos + 1..pos + 5)?.try_into().ok()?;
            Some((u32::from_le_bytes(bytes) as usize, pos + 5))
        }
        0x83 => {
            let bytes: [u8; 8] = blob.get(pos + 1..pos + 9)?.try_into().ok()?;
            let len = u64::from_le_bytes(bytes);
            usize::try_from(len).ok().map(|len| (len, pos + 9))
        }
        _ => None,
    }
}

fn bounded_stderr(bytes: &[u8]) -> String {
    let slice = if bytes.len() > MAX_STDERR_BYTES {
        &bytes[bytes.len() - MAX_STDERR_BYTES..]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).trim().to_owned()
}

pub struct IMessageChannel {
    config: IMessageConfig,
    connected: Arc<AtomicBool>,
    skipped_attributed_body: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

#[derive(Debug, Default)]
pub struct PollStats {
    pub skipped_attributed_body: u64,
    pub skipped_missing_group_guid: u64,
}

impl IMessageChannel {
    pub fn new(config: IMessageConfig) -> Self {
        Self {
            config,
            connected: Arc::new(AtomicBool::new(false)),
            skipped_attributed_body: Arc::new(AtomicU64::new(0)),
            handle: None,
        }
    }
    pub fn is_macos() -> bool {
        cfg!(target_os = "macos")
    }
    pub fn skipped_attributed_body_count(&self) -> u64 {
        self.skipped_attributed_body.load(Ordering::Acquire)
    }
    fn database_path() -> PathBuf {
        waseemos_config::paths::dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Messages/chat.db")
    }
    pub async fn check_permissions() -> Result<bool, WaseemError> {
        let path = Self::database_path();
        tokio::task::spawn_blocking(move || {
            Ok(rusqlite::Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .is_ok())
        })
        .await
        .map_err(|e| WaseemError::channel("imessage", e.to_string()))?
    }
    async fn send_via_applescript(target: &str, message: &str) -> Result<(), WaseemError> {
        let is_group = is_group_target(target);
        let args = build_applescript_args(target, message, is_group);
        let output = tokio::time::timeout(
            Duration::from_secs(30),
            Command::new("osascript")
                .args(&args)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| WaseemError::channel("imessage", "AppleScript timed out".into()))??;
        if !output.status.success() {
            return Err(WaseemError::channel(
                "imessage",
                bounded_stderr(&output.stderr),
            ));
        }
        Ok(())
    }

    fn table_has_column(conn: &rusqlite::Connection, table: &str, column: &str) -> bool {
        let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
            return false;
        };
        let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
            return false;
        };
        for name in rows.flatten() {
            if name.eq_ignore_ascii_case(column) {
                return true;
            }
        }
        false
    }

    fn table_exists(conn: &rusqlite::Connection, table: &str) -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |_| Ok(()),
        )
        .is_ok()
    }

    fn query_after_with_stats(
        path: &std::path::Path,
        last: i64,
    ) -> Result<(i64, Vec<ChannelEvent>, PollStats), WaseemError> {
        let connection =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|e| {
                    WaseemError::channel(
                        "imessage",
                        format!("Grant Full Disk Access to read Messages chat.db: {e}"),
                    )
                })?;
        let has_attr_body = Self::table_has_column(&connection, "message", "attributedBody");
        let has_chats = Self::table_exists(&connection, "chat")
            && Self::table_exists(&connection, "chat_message_join");
        let has_chat_handles = has_chats && Self::table_exists(&connection, "chat_handle_join");
        let attr_expr = if has_attr_body {
            "m.attributedBody"
        } else {
            "NULL"
        };
        let sql = if has_chats {
            let count_expr = if has_chat_handles {
                "(SELECT COUNT(DISTINCT chj.handle_id) FROM chat_handle_join chj WHERE chj.chat_id = c.ROWID)"
            } else {
                "0"
            };
            format!(
                "SELECT m.ROWID, m.guid, m.text, {attr_expr}, h.id, c.guid, c.chat_identifier, {count_expr} \
                 FROM message m \
                 LEFT JOIN handle h ON h.ROWID = m.handle_id \
                 LEFT JOIN chat_message_join cmj ON cmj.message_id = m.ROWID \
                 LEFT JOIN chat c ON c.ROWID = cmj.chat_id \
                 WHERE m.ROWID > ?1 AND m.is_from_me = 0 \
                 GROUP BY m.ROWID \
                 ORDER BY m.ROWID ASC \
                 LIMIT 100"
            )
        } else {
            format!(
                "SELECT m.ROWID, m.guid, m.text, {attr_expr}, h.id, NULL, NULL, 0 \
                 FROM message m \
                 LEFT JOIN handle h ON h.ROWID = m.handle_id \
                 WHERE m.ROWID > ?1 AND m.is_from_me = 0 \
                 ORDER BY m.ROWID ASC \
                 LIMIT 100"
            )
        };
        let mut statement = connection
            .prepare(&sql)
            .map_err(|e| WaseemError::channel("imessage", e.to_string()))?;
        let rows = statement
            .query_map([last], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .map_err(|e| WaseemError::channel("imessage", e.to_string()))?;
        let mut cursor = last;
        let mut events = Vec::new();
        let mut stats = PollStats::default();
        for row in rows {
            let (id, guid, text, attr_blob, handle, chat_guid, chat_identifier, participant_count) =
                row.map_err(|e| WaseemError::channel("imessage", e.to_string()))?;
            cursor = id;
            let Some(sender_handle) = handle.filter(|s| !s.is_empty()) else {
                continue;
            };
            let resolved_text = match text.filter(|s| !s.is_empty()) {
                Some(t) => Some(t),
                None => match attr_blob {
                    Some(blob) if !blob.is_empty() => match decode_attributed_body(&blob) {
                        Ok(decoded) if !decoded.is_empty() => Some(decoded),
                        Ok(_) => {
                            stats.skipped_attributed_body += 1;
                            None
                        }
                        Err(error) => {
                            stats.skipped_attributed_body += 1;
                            if stats.skipped_attributed_body <= 5 {
                                tracing::warn!(
                                    rowid = id,
                                    byte_len = blob.len(),
                                    %error,
                                    "Skipped undecodable iMessage attributedBody row"
                                );
                            }
                            None
                        }
                    },
                    _ => None,
                },
            };
            let Some(text) = resolved_text else {
                continue;
            };
            let is_group = participant_count > 1
                || chat_guid.as_deref().is_some_and(is_group_target)
                || chat_identifier.as_deref().is_some_and(is_group_target);
            if is_group {
                let Some(group_guid) = chat_guid.filter(|s| !s.is_empty()) else {
                    // Fail closed: never redirect a group message into a private DM.
                    stats.skipped_missing_group_guid += 1;
                    tracing::warn!(
                        rowid = id,
                        "Skipped iMessage group row without chat GUID to avoid private DM misrouting"
                    );
                    continue;
                };
                events.push(ChannelEvent {
                    kind: ChannelEventKind::Message {
                        sender_id: Some(sender_handle),
                        text,
                        message_id: guid,
                        sender_name: None,
                        group_id: Some(group_guid.clone()),
                        reply_to: None,
                        mentioned_bot: None,
                    },
                    channel: ChannelKind::Imessage,
                    peer_id: group_guid,
                    timestamp: chrono::Utc::now(),
                });
            } else {
                events.push(ChannelEvent {
                    kind: ChannelEventKind::Message {
                        sender_id: Some(sender_handle.clone()),
                        text,
                        message_id: guid,
                        sender_name: None,
                        group_id: None,
                        reply_to: None,
                        mentioned_bot: None,
                    },
                    channel: ChannelKind::Imessage,
                    peer_id: sender_handle,
                    timestamp: chrono::Utc::now(),
                });
            }
        }
        Ok((cursor, events, stats))
    }

    #[cfg(test)]
    fn query_after(
        path: &std::path::Path,
        last: i64,
    ) -> Result<(i64, Vec<ChannelEvent>), WaseemError> {
        Self::query_after_with_stats(path, last).map(|(cursor, events, _)| (cursor, events))
    }
}
#[async_trait]
impl Channel for IMessageChannel {
    async fn start(&mut self, tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if !self.config.enabled {
            return Err(WaseemError::channel(
                "imessage",
                "Channel is disabled".into(),
            ));
        }
        if !Self::is_macos() {
            return Err(WaseemError::channel(
                "imessage",
                "Native iMessage requires macOS".into(),
            ));
        }
        if self.handle.is_some() {
            return Err(WaseemError::channel("imessage", "Already started".into()));
        }
        let path = Self::database_path();
        let database = path.clone();
        let mut last = tokio::task::spawn_blocking(move || {
            let connection = rusqlite::Connection::open_with_flags(
                database,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            connection.query_row("SELECT COALESCE(MAX(ROWID),0) FROM message", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .await
        .map_err(|e| WaseemError::channel("imessage", e.to_string()))?
        .map_err(|e| {
            WaseemError::channel(
                "imessage",
                format!("Grant Full Disk Access to read Messages chat.db: {e}"),
            )
        })?;
        self.connected.store(true, Ordering::Release);
        let connected = self.connected.clone();
        let skipped = self.skipped_attributed_body.clone();
        self.handle = Some(tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(1));
            loop {
                timer.tick().await;
                let path = path.clone();
                match tokio::task::spawn_blocking(move || Self::query_after_with_stats(&path, last))
                    .await
                {
                    Ok(Ok((cursor, events, stats))) => {
                        last = cursor;
                        if stats.skipped_attributed_body > 0 {
                            skipped.fetch_add(stats.skipped_attributed_body, Ordering::Release);
                        }
                        for event in events {
                            if tx.send(event).await.is_err() {
                                connected.store(false, Ordering::Release);
                                return;
                            }
                        }
                    }
                    _ => {
                        connected.store(false, Ordering::Release);
                        return;
                    }
                }
            }
        }));
        Ok(())
    }
    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        if !self.is_connected() {
            return Err(WaseemError::ChannelNotConnected("imessage".into()));
        }
        if message.media.is_some() {
            return Err(WaseemError::channel(
                "imessage",
                "Media requires a Messages attachment send operation".into(),
            ));
        }
        let text = message
            .text
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| WaseemError::channel("imessage", "Text is required".into()))?;
        Self::send_via_applescript(target, text).await
    }
    async fn stop(&mut self) -> Result<(), WaseemError> {
        self.connected.store(false, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
        Ok(())
    }
    fn kind(&self) -> ChannelKind {
        ChannelKind::Imessage
    }
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }
    fn diagnostics(&self) -> Option<serde_json::Value> {
        Some(json!({
            "skipped_attributed_body_count": self.skipped_attributed_body_count(),
            "platform_supported": Self::is_macos(),
        }))
    }
}
impl Drop for IMessageChannel {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Build a valid Apple NSAttributedString `streamtyped` fixture payload.
    fn make_streamtyped_blob(text: &str) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84\x12NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+");
        let bytes = text.as_bytes();
        if bytes.len() <= 0x80 {
            blob.push(bytes.len() as u8);
        } else if bytes.len() <= u16::MAX as usize {
            blob.push(0x81);
            blob.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        } else {
            blob.push(0x82);
            blob.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        }
        blob.extend_from_slice(bytes);
        blob.extend_from_slice(b"\x86\x84\x02iI\x01");
        blob
    }

    #[test]
    fn reads_new_rows_from_an_actual_sqlite_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE message(guid TEXT,text TEXT,handle_id INTEGER,is_from_me INTEGER DEFAULT 0);CREATE TABLE handle(id TEXT);INSERT INTO handle VALUES('+123');INSERT INTO message(guid,text,handle_id) VALUES('a','old',1),('b','new',1);").unwrap();
        let (cursor, events) = IMessageChannel::query_after(&path, 1).unwrap();
        assert_eq!(cursor, 2);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0].kind,ChannelEventKind::Message{text,..}if text=="new"));
        assert!(IMessageChannel::query_after(&path, cursor)
            .unwrap()
            .1
            .is_empty());
    }

    #[test]
    fn distinguishes_dm_and_group_chats_and_decodes_attributed_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE message(guid TEXT, text TEXT, attributedBody BLOB, handle_id INTEGER, is_from_me INTEGER DEFAULT 0);
             CREATE TABLE handle(id TEXT);
             CREATE TABLE chat(guid TEXT, chat_identifier TEXT);
             CREATE TABLE chat_message_join(chat_id INTEGER, message_id INTEGER);
             CREATE TABLE chat_handle_join(chat_id INTEGER, handle_id INTEGER);
             INSERT INTO handle VALUES('+15550001'),('+15550002');
             INSERT INTO chat VALUES('iMessage;-;+15550001','+15550001'),('iMessage;+;chat998877','chat998877');
             INSERT INTO chat_handle_join VALUES(1,1),(2,1),(2,2);",
        )
        .unwrap();
        let rich_text = "Café hello 👋 — résumé!";
        let rich_blob = make_streamtyped_blob(rich_text);
        db.execute(
            "INSERT INTO message(guid,text,attributedBody,handle_id) VALUES('m1','dm text',NULL,1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO message(guid,text,attributedBody,handle_id) VALUES('m2',NULL,?1,2)",
            [&rich_blob],
        )
        .unwrap();
        db.execute(
            "INSERT INTO message(guid,text,attributedBody,handle_id) VALUES('m3',NULL,?1,1)",
            [b"not-a-typedstream".as_slice()],
        )
        .unwrap();
        db.execute_batch("INSERT INTO chat_message_join VALUES(1,1),(2,2),(2,3);")
            .unwrap();

        let (cursor, events, stats) = IMessageChannel::query_after_with_stats(&path, 0).unwrap();
        assert_eq!(cursor, 3);
        assert_eq!(events.len(), 2);
        assert_eq!(stats.skipped_attributed_body, 1);

        // Row 1: DM uses handle as peer_id and group_id = None.
        assert_eq!(events[0].peer_id, "+15550001");
        assert!(matches!(
            &events[0].kind,
            ChannelEventKind::Message {
                sender_id: Some(sender),
                group_id: None,
                text,
                ..
            } if sender == "+15550001" && text == "dm text"
        ));

        // Row 2: group uses chat GUID as peer_id + group_id, sender handle for policy.
        assert_eq!(events[1].peer_id, "iMessage;+;chat998877");
        assert!(matches!(
            &events[1].kind,
            ChannelEventKind::Message {
                sender_id: Some(sender),
                group_id: Some(group),
                text,
                ..
            } if sender == "+15550002" && group == "iMessage;+;chat998877" && text == rich_text
        ));

        // Cursor advances past the malformed row so the next poll does not loop.
        let (_, again, stats_again) =
            IMessageChannel::query_after_with_stats(&path, cursor).unwrap();
        assert!(again.is_empty());
        assert_eq!(stats_again.skipped_attributed_body, 0);
    }

    #[test]
    fn decodes_u16_length_streamtyped_and_rejects_invalid_blobs() {
        let long_text = "x".repeat(300) + " 🚀";
        let blob = make_streamtyped_blob(&long_text);
        assert_eq!(decode_attributed_body(&blob).unwrap(), long_text);
        assert!(decode_attributed_body(b"random garbage").is_err());
        let oversized = vec![0u8; MAX_ATTRIBUTED_BODY_BYTES + 1];
        assert!(decode_attributed_body(&oversized).is_err());
    }

    #[test]
    fn applescript_args_never_interpolate_user_input_and_select_group_chat() {
        let evil = r#"hello "world" & do shell script "id" \n line2"#;
        let dm_args = build_applescript_args("+15550001", evil, false);
        assert_eq!(dm_args[0], OsString::from("-e"));
        let dm_script = dm_args[1].to_string_lossy();
        assert!(dm_script.contains("item 1 of argv"));
        assert!(dm_script.contains("item 2 of argv"));
        assert!(dm_script.contains("buddy"));
        assert!(!dm_script.contains(evil));
        assert_eq!(dm_args[2], OsString::from("--"));
        assert_eq!(dm_args[3], OsString::from("+15550001"));
        assert_eq!(dm_args[4], OsString::from(evil));

        let group_args = build_applescript_args("iMessage;+;chat998877", evil, true);
        let group_script = group_args[1].to_string_lossy();
        assert!(group_script.contains("chat id (item 1 of argv)"));
        assert!(!group_script.contains("buddy"));
        assert!(!group_script.contains("iMessage;+;chat998877"));
        assert!(!group_script.contains(evil));
        assert!(is_group_target("iMessage;+;chat998877"));
        assert!(is_group_target("chat123456"));
        assert!(!is_group_target("+15550001"));
        assert!(!is_group_target("iMessage;-;+15550001"));
    }
}
