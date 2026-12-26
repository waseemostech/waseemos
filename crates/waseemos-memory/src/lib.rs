//! # waseemos-memory
//!
//! Persistent keyword BM25 full-text memory retrieval for WaseemOS.
//!
//! Scope and contract (`W-P1-19`):
//! - Memory is shared across sessions using the same `<workspace>/.waseemos/memory`
//!   index; every hit records its provenance (`session_id` and `timestamp`).
//! - Index schema (`body`, `timestamp`, `session_id`) is unchanged so existing
//!   on-disk indexes (including older Tantivy 0.22 indexes) open without migration.
//! - `index_message` uses `ReloadPolicy::Manual` and explicitly reloads the reader
//!   after every commit, so an immediate `search` deterministically sees a stored
//!   document without sleeps.
//! - Search deduplicates results by exact trimmed `body` (preserving the highest
//!   BM25-scoring hit) after over-fetching candidates.
//! - Queries are matched as plain keywords: Lucene/Tantivy query syntax characters
//!   are stripped into whitespace so punctuation like `"`, `:`, `(` or `\` never
//!   causes a query-parse error; terms are combined with conjunction semantics.

use std::path::PathBuf;
use tantivy::schema::*;
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy};
use waseemos_types::WaseemError;

/// Maximum bytes of text accepted by one `index` call (64 KiB).
pub const MAX_MEMORY_BYTES: usize = 64 * 1024;

/// One deduplicated search hit with provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryHit {
    /// Stored body text.
    pub body: String,
    /// Unix timestamp (seconds) when indexed.
    pub timestamp: i64,
    /// Canonical session key that stored the entry.
    pub session_id: String,
}

pub struct SearchEngine {
    index: Index,
    reader: IndexReader,
    writer_gate: std::sync::Mutex<()>,
    body: Field,
    timestamp: Field,
    session_id: Field,
}

/// Convert a user/model query string into safe plain keywords (spaces between
/// terms, all Tantivy query DSL metacharacters removed).
pub fn sanitize_query(query: &str) -> String {
    let stripped: String = query
        .chars()
        .map(|c| match c {
            '+' | '-' | '=' | '&' | '|' | '>' | '<' | '!' | '(' | ')' | '{' | '}' | '[' | ']'
            | '^' | '"' | '~' | '*' | '?' | ':' | '\\' | '/' => ' ',
            other => other,
        })
        .collect();
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl SearchEngine {
    pub fn new(path: PathBuf) -> Result<Self, WaseemError> {
        let mut schema_builder = Schema::builder();
        let body = schema_builder.add_text_field("body", TEXT | STORED);
        let timestamp = schema_builder.add_i64_field("timestamp", INDEXED | STORED);
        let session_id = schema_builder.add_text_field("session_id", STRING | STORED);
        let schema = schema_builder.build();

        std::fs::create_dir_all(&path).map_err(WaseemError::Io)?;
        let index = Index::open_or_create(
            tantivy::directory::MmapDirectory::open(&path)
                .map_err(|e| WaseemError::Config(e.to_string()))?,
            schema,
        )
        .map_err(|e| WaseemError::Config(e.to_string()))?;

        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(|e| WaseemError::Config(e.to_string()))?;

        Ok(Self {
            index,
            reader,
            writer_gate: std::sync::Mutex::new(()),
            body,
            timestamp,
            session_id,
        })
    }

    /// Index a text note (max 64 KiB) for `session_id`, committing synchronously.
    pub fn index_message(&self, text: &str, session_id: &str) -> Result<(), WaseemError> {
        if text.trim().is_empty() {
            return Err(WaseemError::Config("Memory text must be non-empty".into()));
        }
        if text.len() > MAX_MEMORY_BYTES {
            return Err(WaseemError::Config(format!(
                "Memory text is {} bytes, exceeding the {}-byte (64 KiB) limit per entry",
                text.len(),
                MAX_MEMORY_BYTES
            )));
        }
        let _write = self
            .writer_gate
            .lock()
            .map_err(|_| WaseemError::Config("Memory writer lock was poisoned".into()))?;
        if self
            .search_hits(text, 1000)?
            .iter()
            .any(|hit| hit.body.trim() == text.trim())
        {
            return Ok(());
        }
        let mut index_writer: IndexWriter = self.index.writer(50_000_000).map_err(|e| {
            let detail = e.to_string();
            if detail.contains("LockBusy") || detail.to_lowercase().contains("lock") {
                WaseemError::Config(format!(
                    "Memory index is locked by another process or writer: {detail}"
                ))
            } else {
                WaseemError::Config(detail)
            }
        })?;
        let timestamp = chrono::Utc::now().timestamp();

        let mut doc = tantivy::TantivyDocument::default();
        doc.add_text(self.body, text);
        doc.add_i64(self.timestamp, timestamp);
        doc.add_text(self.session_id, session_id);

        index_writer
            .add_document(doc)
            .map_err(|e| WaseemError::Config(e.to_string()))?;
        index_writer
            .commit()
            .map_err(|e| WaseemError::Config(e.to_string()))?;
        // Reload the manual reader synchronously so the just-committed entry is
        // visible to the very next search.
        self.reader
            .reload()
            .map_err(|e| WaseemError::Config(format!("Memory reader reload failed: {e}")))?;

        Ok(())
    }

    /// Delete all persistent memory notes after the caller authorizes the clear.
    pub fn clear(&self) -> Result<(), WaseemError> {
        let _write = self
            .writer_gate
            .lock()
            .map_err(|_| WaseemError::Config("Memory writer lock was poisoned".into()))?;
        let mut index_writer: IndexWriter<tantivy::TantivyDocument> = self
            .index
            .writer(50_000_000)
            .map_err(|error| WaseemError::Config(format!("Memory index writer failed: {error}")))?;
        index_writer
            .delete_all_documents()
            .map_err(|error| WaseemError::Config(format!("Memory clear failed: {error}")))?;
        index_writer
            .commit()
            .map_err(|error| WaseemError::Config(format!("Memory clear commit failed: {error}")))?;
        self.reader.reload().map_err(|error| {
            WaseemError::Config(format!("Memory reader reload failed: {error}"))
        })?;
        Ok(())
    }

    /// Search for deduplicated hits with provenance (up to `limit` distinct texts).
    pub fn search_hits(
        &self,
        query_str: &str,
        limit: usize,
    ) -> Result<Vec<MemoryHit>, WaseemError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if limit > 1000 {
            return Err(WaseemError::Config(
                "Memory search limit must not exceed 1000".into(),
            ));
        }
        let sanitized = sanitize_query(query_str);
        if sanitized.trim().is_empty() {
            return Ok(Vec::new());
        }
        self.reader
            .reload()
            .map_err(|e| WaseemError::Config(format!("Memory reader reload failed: {e}")))?;
        let searcher = self.reader.searcher();
        let mut query_parser = tantivy::query::QueryParser::for_index(&self.index, vec![self.body]);
        query_parser.set_conjunction_by_default();
        let query = query_parser
            .parse_query(&sanitized)
            .map_err(|e| WaseemError::Config(format!("Memory query error: {e}")))?;

        let fetch = (limit * 10).clamp(50, 1000);
        let top_docs = searcher
            .search(
                &query,
                &tantivy::collector::TopDocs::with_limit(fetch).order_by_score(),
            )
            .map_err(|e| WaseemError::Config(e.to_string()))?;

        let mut seen = std::collections::HashSet::new();
        let mut hits = Vec::new();
        for (_score, doc_address) in top_docs {
            let retrieved_doc: tantivy::TantivyDocument = searcher
                .doc(doc_address)
                .map_err(|e| WaseemError::Config(e.to_string()))?;
            let Some(body_val) = retrieved_doc.get_first(self.body).and_then(|v| v.as_str()) else {
                continue;
            };
            let key = body_val.trim().to_string();
            if !seen.insert(key) {
                continue;
            }
            let timestamp = retrieved_doc
                .get_first(self.timestamp)
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let session_id = retrieved_doc
                .get_first(self.session_id)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            hits.push(MemoryHit {
                body: body_val.to_string(),
                timestamp,
                session_id,
            });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    /// Search returning only body strings (kept for simple callers/tests).
    pub fn search(&self, query_str: &str, limit: usize) -> Result<Vec<String>, WaseemError> {
        Ok(self
            .search_hits(query_str, limit)?
            .into_iter()
            .map(|hit| hit.body)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy_legacy_fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tantivy-0.22");
        for entry in std::fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), directory.path().join(entry.file_name())).unwrap();
        }
        directory
    }

    #[test]
    fn indexes_reopens_and_reads_a_real_legacy_index() {
        let directory = copy_legacy_fixture();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        assert_eq!(
            engine.search("migrationpayload", 5).unwrap(),
            vec!["persistent migrationpayload اردو"]
        );
        engine
            .index_message("new persistent entry uniqueafterupgrade", "test")
            .unwrap();
        drop(engine);
        let reopened = SearchEngine::new(directory.path().into()).unwrap();
        assert_eq!(
            reopened.search("uniqueafterupgrade", 5).unwrap(),
            vec!["new persistent entry uniqueafterupgrade"]
        );
        assert_eq!(
            reopened.search("migrationpayload", 5).unwrap(),
            vec!["persistent migrationpayload اردو"]
        );
        assert!(reopened.search("test", 0).unwrap().is_empty());
    }

    #[test]
    fn simultaneous_writes_commit_without_losing_documents() {
        let directory = tempfile::tempdir().unwrap();
        let engine = std::sync::Arc::new(SearchEngine::new(directory.path().into()).unwrap());
        let workers: Vec<_> = (0..2)
            .map(|number| {
                let engine = engine.clone();
                std::thread::spawn(move || {
                    engine
                        .index_message(&format!("concurrencydocument number{number}"), "test")
                        .unwrap()
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(engine.search("concurrencydocument", 10).unwrap().len(), 2);
    }

    #[test]
    fn immediate_read_after_write_without_sleep_50_iterations() {
        let directory = tempfile::tempdir().unwrap();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        // Intentionally zero sleeps: Manual reload policy + explicit reload.
        for iteration in 0..50 {
            let text = format!("immediate readback token{iteration} note");
            engine.index_message(&text, "session-1").unwrap();
            let hits = engine.search_hits(&text, 5).unwrap();
            assert!(
                hits.iter().any(|hit| hit.body == text),
                "iteration {iteration} did not immediately observe its write"
            );
        }
    }

    #[test]
    fn duplicates_are_deduplicated_and_provenance_is_preserved_across_sessions() {
        let directory = tempfile::tempdir().unwrap();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        for _ in 0..5 {
            engine
                .index_message("release freeze is Friday", "channel:alice:main")
                .unwrap();
        }
        let hits = engine.search_hits("release freeze", 5).unwrap();
        assert_eq!(
            hits.len(),
            1,
            "duplicates must collapse to one hit: {hits:?}"
        );
        assert_eq!(hits[0].body, "release freeze is Friday");
        assert_eq!(hits[0].session_id, "channel:alice:main");
        assert!(hits[0].timestamp > 0);
        assert_eq!(engine.search("release freeze", 5).unwrap().len(), 1);
    }

    #[test]
    fn punctuation_queries_never_fail_with_query_syntax_errors() {
        let directory = tempfile::tempdir().unwrap();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        engine
            .index_message("error timeout at C:\\Users\\test path", "s1")
            .unwrap();
        for query in [
            "C:\\Users\\test",
            "\"unclosed quote",
            "foo (bar): C:\\path",
            "error::timeout",
            "a AND b OR (c)",
            "   ",
        ] {
            let result = engine.search(query, 5);
            assert!(result.is_ok(), "query {query:?} failed: {result:?}");
        }
        let hits = engine.search("C:\\Users\\test", 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("error timeout"));
    }

    #[test]
    fn oversize_entries_are_rejected_and_nothing_is_indexed() {
        let directory = tempfile::tempdir().unwrap();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        engine.index_message("kept prior note", "s").unwrap();
        let oversize = format!("uniqueoversizetoken {}", "x".repeat(MAX_MEMORY_BYTES + 1));
        let error = engine.index_message(&oversize, "s").unwrap_err();
        assert!(
            error.to_string().contains("64 KiB") && error.to_string().contains("exceeding"),
            "{error}"
        );
        assert!(engine.search("uniqueoversizetoken", 5).unwrap().is_empty());
        assert_eq!(engine.search("kept prior", 5).unwrap().len(), 1);
        assert!(engine.index_message("   ", "s").is_err());
    }

    #[test]
    fn writer_lock_busy_returns_explicit_locked_message() {
        let directory = tempfile::tempdir().unwrap();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        let _held_writer: IndexWriter<tantivy::TantivyDocument> =
            engine.index.writer(50_000_000).unwrap();
        let error = engine
            .index_message("blocked by lock note", "s")
            .unwrap_err();
        assert!(
            error.to_string().contains("locked by another process"),
            "{error}"
        );
    }

    #[test]
    fn legacy_index_supports_dedup_and_provenance_after_upgrade() {
        let directory = copy_legacy_fixture();
        let engine = SearchEngine::new(directory.path().into()).unwrap();
        engine
            .index_message("post upgrade fact", "session-after-upgrade")
            .unwrap();
        engine
            .index_message("post upgrade fact", "session-after-upgrade")
            .unwrap();
        let hits = engine.search_hits("post upgrade", 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, "session-after-upgrade");
        let legacy = engine.search_hits("migrationpayload", 5).unwrap();
        assert_eq!(legacy.len(), 1);
        assert!(legacy[0].body.contains("migrationpayload"));
    }
}
