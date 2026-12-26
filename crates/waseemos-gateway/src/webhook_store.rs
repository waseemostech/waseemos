//! Durable SQLite storage for webhook endpoints and replay-protection nonces (`W-P1-10`).
//!
//! Database file: `<data_dir>/webhooks.db`. Endpoint secrets live inside the
//! serialized `data` JSON column; the database file is created with restrictive
//! permissions (`0600` on Unix; Windows inherits the user-profile ACL of the
//! data directory). All synchronous `rusqlite` work runs on `spawn_blocking`
//! behind a short-held `std::sync::Mutex` (never across an `.await`).

use crate::webhook::WebhookEndpoint;
use rusqlite::params;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::task::spawn_blocking;
use waseemos_types::WaseemError;

#[derive(Clone, Debug)]
pub struct WebhookStore {
    conn: Arc<Mutex<rusqlite::Connection>>,
}

fn db_err(context: &str, error: impl std::fmt::Display) -> WaseemError {
    WaseemError::Config(format!("Webhook store {context}: {error}"))
}

impl WebhookStore {
    pub async fn open(path: PathBuf) -> Result<Self, WaseemError> {
        let path_for_thread = path.clone();
        let conn = spawn_blocking(move || -> Result<rusqlite::Connection, WaseemError> {
            if let Some(parent) = path_for_thread.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| db_err("creating parent directory", e))?;
            }
            let conn = rusqlite::Connection::open(&path_for_thread)
                .map_err(|e| db_err("opening database", e))?;
            conn.busy_timeout(std::time::Duration::from_secs(5))
                .map_err(|e| db_err("setting busy_timeout", e))?;
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE IF NOT EXISTS webhook_endpoints (
                     id TEXT PRIMARY KEY,
                     data TEXT NOT NULL,
                     created_at INTEGER NOT NULL,
                     ephemeral INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE IF NOT EXISTS webhook_nonces (
                     nonce TEXT PRIMARY KEY,
                     seen_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_webhook_nonces_seen_at
                     ON webhook_nonces(seen_at);",
            )
            .map_err(|e| db_err("initializing schema", e))?;
            Ok(conn)
        })
        .await
        .map_err(|e| db_err("open task", e))??;

        // Restrict database file permissions on Unix so stored HMAC secrets are
        // readable only by the gateway OS user. Windows uses the inherited ACL
        // of the user-profile data directory.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = path.clone();
            spawn_blocking(move || {
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))
            })
            .await
            .map_err(|e| db_err("permissions task", e))?
            .map_err(|e| db_err("restricting file permissions", e))?;
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub async fn load_endpoints(&self) -> Result<Vec<WebhookEndpoint>, WaseemError> {
        let conn = self.conn.clone();
        spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn
                .prepare("SELECT data FROM webhook_endpoints ORDER BY created_at ASC, id ASC")
                .map_err(|e| db_err("preparing load query", e))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| db_err("querying endpoints", e))?;
            let mut endpoints = Vec::new();
            for row in rows {
                let text = row.map_err(|e| db_err("reading endpoint row", e))?;
                let endpoint: WebhookEndpoint = serde_json::from_str(&text).map_err(|e| {
                    db_err(
                        "corrupt persisted endpoint row in webhooks.db (refusing to silently drop a registered webhook)",
                        e,
                    )
                })?;
                endpoints.push(endpoint);
            }
            Ok(endpoints)
        })
        .await
        .map_err(|e| db_err("load task", e))?
    }

    pub async fn upsert_endpoint(&self, endpoint: &WebhookEndpoint) -> Result<(), WaseemError> {
        let conn = self.conn.clone();
        let endpoint = endpoint.clone();
        spawn_blocking(move || {
            let data =
                serde_json::to_string(&endpoint).map_err(|e| db_err("serializing endpoint", e))?;
            let now = chrono::Utc::now().timestamp();
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO webhook_endpoints (id, data, created_at, ephemeral)
                 VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT(id) DO UPDATE SET data = excluded.data",
                params![endpoint.id, data, now],
            )
            .map_err(|e| db_err("saving endpoint", e))?;
            Ok(())
        })
        .await
        .map_err(|e| db_err("upsert task", e))?
    }

    pub async fn delete_endpoint(&self, id: &str) -> Result<bool, WaseemError> {
        let conn = self.conn.clone();
        let id = id.to_owned();
        spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let rows = conn
                .execute("DELETE FROM webhook_endpoints WHERE id = ?1", params![id])
                .map_err(|e| db_err("deleting endpoint", e))?;
            Ok(rows > 0)
        })
        .await
        .map_err(|e| db_err("delete endpoint task", e))?
    }

    /// Atomically prune expired nonces and insert `nonce` with primary-key uniqueness.
    /// Returns `true` if newly recorded, `false` if the nonce already existed.
    pub async fn record_nonce(
        &self,
        nonce: &str,
        now_unix: u64,
        window_secs: u64,
    ) -> Result<bool, WaseemError> {
        let conn = self.conn.clone();
        let nonce = nonce.to_owned();
        spawn_blocking(move || {
            let cutoff = now_unix.saturating_sub(window_secs) as i64;
            let now = now_unix as i64;
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            let tx = conn
                .unchecked_transaction()
                .map_err(|e| db_err("starting nonce transaction", e))?;
            tx.execute(
                "DELETE FROM webhook_nonces WHERE seen_at <= ?1",
                params![cutoff],
            )
            .map_err(|e| db_err("pruning expired nonces", e))?;
            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO webhook_nonces (nonce, seen_at) VALUES (?1, ?2)",
                    params![nonce, now],
                )
                .map_err(|e| db_err("recording nonce", e))?;
            tx.commit()
                .map_err(|e| db_err("committing nonce transaction", e))?;
            Ok(inserted == 1)
        })
        .await
        .map_err(|e| db_err("nonce task", e))?
    }

    pub async fn delete_nonce(&self, nonce: &str) -> Result<(), WaseemError> {
        let conn = self.conn.clone();
        let nonce = nonce.to_owned();
        spawn_blocking(move || {
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "DELETE FROM webhook_nonces WHERE nonce = ?1",
                params![nonce],
            )
            .map_err(|e| db_err("deleting nonce", e))?;
            Ok(())
        })
        .await
        .map_err(|e| db_err("delete nonce task", e))?
    }
}
