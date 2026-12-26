//! Cron scheduler service for WaseemOS Gateway (`W-P1-09`).
//!
//! Architecture:
//! - `CronService` exposes interior-mutability `&self` APIs; no outer mutex is
//!   needed and no lock is held across `.await` for in-memory map operations.
//! - A single worker task owns the 1 s tick + bounded command channel. It never
//!   awaits an agent run inline: every due job and manual `cron.run` is spawned
//!   into a tracked `JoinSet` guarded by a global concurrency semaphore
//!   (`agents.defaults.max_concurrent_jobs`, 1..=32, default 4).
//! - A job that is still running when its next occurrence is due is skipped
//!   with a recorded `skipped` run entry (never silently dropped), and
//!   `next_run` always advances to the first occurrence strictly after `now`
//!   so overruns/downtime never cause catch-up bursts (`skip_missed` policy).
//! - Run history is persisted in SQLite (`cron_runs`, last 50 runs per job);
//!   runs interrupted by a crash are marked `interrupted` on the next start.
//! - Validation happens before persistence: schedule, name/prompt bounds,
//!   trigger support (`Event` is rejected explicitly), model shape and
//!   `channel:target` syntax. The gateway additionally checks that the channel
//!   adapter is registered and, before spending model tokens, connected.
//! - `WASEEMOS_SKIP_CRON=1` disables execution only: persisted jobs are still
//!   loaded and listed, reads/deletes/disabled-job writes work, and every
//!   action that would schedule or execute a job fails with an explicit
//!   `Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1` error.

use chrono::{DateTime, Utc};
use cron::Schedule;
use futures_util::FutureExt;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch, RwLock, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::MissedTickBehavior;
use tracing::{error, info, warn};
use uuid::Uuid;
use waseemos_types::channel::ChannelKind;
use waseemos_types::message::{ChatMessage, MessageRole};
use waseemos_types::WaseemError;

/// Default global limit on concurrently executing cron jobs.
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 4;
/// Upper bound for `agents.defaults.max_concurrent_jobs`.
pub const MAX_CONCURRENT_JOBS_LIMIT: usize = 32;
/// Persisted run-history rows kept per job (older rows are pruned).
pub const MAX_RUN_RECORDS_PER_JOB: usize = 50;
/// Default and maximum `limit` accepted by `cron.runs`.
pub const DEFAULT_RUNS_QUERY_LIMIT: usize = 20;
pub const MAX_RUNS_QUERY_LIMIT: usize = 200;
/// Whole-message window retained for `cron:<job_id>` session history.
/// Trimming always removes complete turns (never splits tool_use/tool_result).
pub const CRON_SESSION_MAX_MESSAGES: usize = 80;
/// Environment switch that disables cron execution while keeping data visible.
pub const SKIP_CRON_ENV: &str = "WASEEMOS_SKIP_CRON";
/// Exact error text used whenever an action requires scheduling/execution
/// while `WASEEMOS_SKIP_CRON=1`.
pub const SKIP_CRON_ERROR: &str = "Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1";
/// Exact error text for the unsupported event trigger.
pub const EVENT_TRIGGER_UNSUPPORTED: &str =
    "Event triggers are not supported in this build; use 'Recurring' or 'OneShot'";
const MAX_JOB_NAME_CHARS: usize = 128;
const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_MODEL_CHARS: usize = 256;
const MAX_ERROR_CHARS: usize = 2000;
const COMMAND_CHANNEL_CAPACITY: usize = 100;
const STOP_DRAIN_TIMEOUT: Duration = Duration::from_secs(8);
/// Time a cancelled run is given to return on its own so its session writer
/// finishes before the run task ends. Must stay below `STOP_DRAIN_TIMEOUT`.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Unique identifier for a cron job.
pub type JobId = String;

/// Type of cron job trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum JobTrigger {
    /// Recurring job based on cron expression.
    #[default]
    Recurring,
    /// One-time job that runs once then disables itself.
    OneShot,
    /// Not supported in this build; rejected on create/update and disabled on load.
    Event,
}

impl JobTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            JobTrigger::Recurring => "recurring",
            JobTrigger::OneShot => "oneshot",
            JobTrigger::Event => "event",
        }
    }
    fn from_db(value: &str) -> Option<Self> {
        match value {
            "recurring" => Some(JobTrigger::Recurring),
            "oneshot" => Some(JobTrigger::OneShot),
            "event" => Some(JobTrigger::Event),
            _ => None,
        }
    }
    fn validate_supported(self) -> Result<(), WaseemError> {
        if self == JobTrigger::Event {
            Err(WaseemError::Config(EVENT_TRIGGER_UNSUPPORTED.into()))
        } else {
            Ok(())
        }
    }
}

/// A scheduled cron job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronJob {
    /// Unique job identifier.
    pub id: JobId,
    /// Human-readable job name.
    pub name: String,
    /// Cron expression (5-field or 6/7-field with seconds).
    pub schedule: String,
    /// The prompt/text to send to the agent.
    pub prompt: String,
    /// Job type/trigger mode.
    #[serde(default)]
    pub trigger: JobTrigger,
    /// Whether the job is enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Model to use for this job (optional, uses default if not set).
    pub model: Option<String>,
    /// Channel to send result to (`channel:target`, optional).
    pub channel: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last run timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run: Option<DateTime<Utc>>,
    /// Next scheduled run timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run: Option<DateTime<Utc>>,
    /// Number of times this job has run (scheduled + manual, including skipped).
    #[serde(default)]
    pub run_count: u64,
    /// Last error message if the last run or its delivery failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Occurrences skipped because they were missed while offline/overrunning
    /// or because the previous run of this job was still active.
    #[serde(default)]
    pub skipped_count: u64,
}

fn default_true() -> bool {
    true
}

impl CronJob {
    /// Create a new validated recurring job.
    pub fn new(name: String, schedule: String, prompt: String) -> Result<Self, WaseemError> {
        validate_name(&name)?;
        validate_prompt(&prompt)?;
        let parsed = parse_schedule(&schedule)?;
        let now = Utc::now();
        let next_run = parsed
            .after(&now)
            .next()
            .ok_or_else(|| WaseemError::Config("Cron schedule never occurs after now".into()))?;
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            name: name.trim().to_string(),
            schedule: schedule.trim().to_string(),
            prompt,
            trigger: JobTrigger::Recurring,
            enabled: true,
            model: None,
            channel: None,
            created_at: now,
            last_run: None,
            next_run: Some(next_run),
            run_count: 0,
            last_error: None,
            skipped_count: 0,
        })
    }

    /// Recompute `next_run` as the first occurrence strictly after `now`.
    /// Disabled jobs and schedules that never occur have `next_run = None`.
    pub fn update_next_run(&mut self) {
        self.next_run = if self.enabled {
            parse_schedule(&self.schedule)
                .ok()
                .and_then(|schedule| schedule.after(&Utc::now()).next())
        } else {
            None
        };
    }

    /// Check if the job is due to run now.
    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        if !self.enabled || self.trigger == JobTrigger::Event {
            return false;
        }
        match self.next_run {
            Some(next) => now >= next,
            None => false,
        }
    }
}

/// Terminal (or in-flight) state of one recorded cron run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Success,
    Error,
    Skipped,
    Cancelled,
    Interrupted,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Success => "success",
            RunStatus::Error => "error",
            RunStatus::Skipped => "skipped",
            RunStatus::Cancelled => "cancelled",
            RunStatus::Interrupted => "interrupted",
        }
    }
    fn from_db(value: &str) -> Option<Self> {
        match value {
            "running" => Some(RunStatus::Running),
            "success" => Some(RunStatus::Success),
            "error" => Some(RunStatus::Error),
            "skipped" => Some(RunStatus::Skipped),
            "cancelled" => Some(RunStatus::Cancelled),
            "interrupted" => Some(RunStatus::Interrupted),
            _ => None,
        }
    }
}

/// One persisted cron run (SQLite `cron_runs`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronRunRecord {
    pub run_id: String,
    pub job_id: String,
    pub status: RunStatus,
    /// `"schedule"` or `"manual"`.
    pub trigger: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<u64>,
    /// Secret-scrubbed failure summary (model run failure, skip reason or cancellation).
    pub error: Option<String>,
    pub session_id: Option<String>,
    /// Separate from model run status: `None` (no channel configured),
    /// `Some("delivered")` or `Some("failed: <reason>")`.
    pub delivery_status: Option<String>,
    /// Missed occurrences skipped by this run (schedule mode).
    pub skipped_count: u64,
}

/// What the gateway executor reports for a successful model run.
#[derive(Debug, Clone, Default)]
pub struct JobOutcome {
    pub output: String,
    pub delivery_status: Option<String>,
    pub delivery_error: Option<String>,
}

/// Context handed to the executor for one run.
#[derive(Clone)]
pub struct JobRunContext {
    pub run_id: String,
    pub job_id: String,
    /// Becomes `true` when the scheduler is stopping; the executor future is
    /// dropped (and session state finalized) on cancellation.
    pub cancel: watch::Receiver<bool>,
}

pub type JobExecutor = Arc<
    dyn Fn(
            CronJob,
            JobRunContext,
        ) -> Pin<Box<dyn Future<Output = Result<JobOutcome, WaseemError>> + Send>>
        + Send
        + Sync,
>;

/// Store for persisting cron jobs and run history (SQLite, `spawn_blocking`).
pub struct CronStore {
    db: Arc<StdMutex<rusqlite::Connection>>,
}

impl CronStore {
    /// Create or open a cron store at the given path.
    pub fn new(db_path: &str) -> Result<Self, WaseemError> {
        let conn = rusqlite::Connection::open(db_path)
            .map_err(|e| WaseemError::Config(format!("Failed to open cron store: {e}")))?;
        let store = Self {
            db: Arc::new(StdMutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), WaseemError> {
        let db = self
            .db
            .lock()
            .map_err(|_| WaseemError::Config("Cron store lock poisoned".into()))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS cron_jobs (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                schedule TEXT NOT NULL,
                prompt TEXT NOT NULL,
                trigger_type TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                model TEXT,
                channel TEXT,
                created_at TEXT NOT NULL,
                last_run TEXT,
                next_run TEXT,
                run_count INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                skipped_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_cron_jobs_enabled ON cron_jobs(enabled);
            CREATE TABLE IF NOT EXISTS cron_runs (
                run_id TEXT PRIMARY KEY,
                job_id TEXT NOT NULL,
                status TEXT NOT NULL,
                trigger TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                duration_ms INTEGER,
                error TEXT,
                session_id TEXT,
                delivery_status TEXT,
                skipped_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_cron_runs_job ON cron_runs(job_id, started_at DESC);",
        )
        .map_err(|e| WaseemError::Config(format!("Failed to initialize cron tables: {e}")))?;
        // Migrate databases created before `skipped_count` existed.
        let mut statement = db
            .prepare("PRAGMA table_info(cron_jobs)")
            .map_err(|e| WaseemError::Config(format!("Failed to inspect cron table: {e}")))?;
        let columns: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| WaseemError::Config(format!("Failed to inspect cron table: {e}")))?
            .collect::<Result<_, _>>()
            .map_err(|e| WaseemError::Config(format!("Failed to inspect cron table: {e}")))?;
        drop(statement);
        if !columns.iter().any(|column| column == "skipped_count") {
            db.execute(
                "ALTER TABLE cron_jobs ADD COLUMN skipped_count INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .map_err(|e| WaseemError::Config(format!("Failed to migrate cron table: {e}")))?;
        }
        Ok(())
    }

    async fn with_conn<T, F>(&self, operation: F) -> Result<T, WaseemError>
    where
        T: Send + 'static,
        F: FnOnce(&rusqlite::Connection) -> Result<T, WaseemError> + Send + 'static,
    {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db
                .lock()
                .map_err(|_| WaseemError::Config("Cron store lock poisoned".into()))?;
            operation(&conn)
        })
        .await
        .map_err(|e| WaseemError::Config(format!("Cron store task failed: {e}")))?
    }

    /// Load all jobs from store.
    pub async fn load_all(&self) -> Result<Vec<CronJob>, WaseemError> {
        self.with_conn(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT id, name, schedule, prompt, trigger_type, enabled, model, channel,
                        created_at, last_run, next_run, run_count, last_error, skipped_count
                 FROM cron_jobs",
                )
                .map_err(|e| WaseemError::Config(format!("Failed to prepare query: {e}")))?;
            let jobs = stmt
                .query_map([], |row| {
                    let trigger_text: String = row.get(4)?;
                    let trigger = JobTrigger::from_db(&trigger_text).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            format!("Unknown cron trigger: {trigger_text}").into(),
                        )
                    })?;
                    let run_count = u64::try_from(row.get::<_, i64>(11)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            11,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?;
                    let skipped_count = u64::try_from(row.get::<_, i64>(13)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            13,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?;
                    Ok(CronJob {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        schedule: row.get(2)?,
                        prompt: row.get(3)?,
                        trigger,
                        enabled: row.get::<_, i32>(5)? != 0,
                        model: row.get(6)?,
                        channel: row.get(7)?,
                        created_at: parse_stored_date(row, 8)?.ok_or(
                            rusqlite::Error::InvalidColumnType(
                                8,
                                "created_at".into(),
                                rusqlite::types::Type::Null,
                            ),
                        )?,
                        last_run: parse_stored_date(row, 9)?,
                        next_run: parse_stored_date(row, 10)?,
                        run_count,
                        last_error: row.get(12)?,
                        skipped_count,
                    })
                })
                .map_err(|e| WaseemError::Config(format!("Query failed: {e}")))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| WaseemError::Config(format!("Row parsing failed: {e}")))?;
            Ok(jobs)
        })
        .await
    }

    /// Save (insert or replace) a job.
    pub async fn save(&self, job: &CronJob) -> Result<(), WaseemError> {
        let job = job.clone();
        self.with_conn(move |db| {
            let run_count = i64::try_from(job.run_count)
                .map_err(|_| WaseemError::Config("Cron run count overflow".into()))?;
            let skipped_count = i64::try_from(job.skipped_count)
                .map_err(|_| WaseemError::Config("Cron skipped count overflow".into()))?;
            db.execute(
                "INSERT OR REPLACE INTO cron_jobs
                 (id, name, schedule, prompt, trigger_type, enabled, model, channel,
                  created_at, last_run, next_run, run_count, last_error, skipped_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                rusqlite::params![
                    job.id,
                    job.name,
                    job.schedule,
                    job.prompt,
                    job.trigger.as_str(),
                    job.enabled,
                    job.model,
                    job.channel,
                    job.created_at.to_rfc3339(),
                    job.last_run.map(|date| date.to_rfc3339()),
                    job.next_run.map(|date| date.to_rfc3339()),
                    run_count,
                    job.last_error,
                    skipped_count,
                ],
            )
            .map_err(|e| WaseemError::Config(format!("Failed to save job: {e}")))?;
            Ok(())
        })
        .await
    }

    /// Delete a job and its run history. Returns whether a job row existed.
    pub async fn delete(&self, job_id: &str) -> Result<bool, WaseemError> {
        let job_id = job_id.to_string();
        self.with_conn(move |db| {
            let changed = db
                .execute("DELETE FROM cron_jobs WHERE id = ?1", [&job_id])
                .map_err(|e| WaseemError::Config(format!("Failed to delete job: {e}")))?;
            db.execute("DELETE FROM cron_runs WHERE job_id = ?1", [&job_id])
                .map_err(|e| WaseemError::Config(format!("Failed to delete job runs: {e}")))?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn insert_run(&self, record: &CronRunRecord) -> Result<(), WaseemError> {
        let record = record.clone();
        self.with_conn(move |db| {
            db.execute(
                "INSERT OR REPLACE INTO cron_runs
                 (run_id, job_id, status, trigger, started_at, finished_at, duration_ms,
                  error, session_id, delivery_status, skipped_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    record.run_id,
                    record.job_id,
                    record.status.as_str(),
                    record.trigger,
                    record.started_at.to_rfc3339(),
                    record.finished_at.map(|date| date.to_rfc3339()),
                    record.duration_ms.map(|ms| ms as i64),
                    record.error,
                    record.session_id,
                    record.delivery_status,
                    record.skipped_count as i64,
                ],
            )
            .map_err(|e| WaseemError::Config(format!("Failed to record cron run: {e}")))?;
            Ok(())
        })
        .await
    }

    pub async fn finish_run(&self, record: &CronRunRecord) -> Result<(), WaseemError> {
        let record = record.clone();
        self.with_conn(move |db| {
            db.execute(
                "UPDATE cron_runs SET status = ?2, finished_at = ?3, duration_ms = ?4,
                    error = ?5, delivery_status = ?6, skipped_count = ?7
                 WHERE run_id = ?1",
                rusqlite::params![
                    record.run_id,
                    record.status.as_str(),
                    record.finished_at.map(|date| date.to_rfc3339()),
                    record.duration_ms.map(|ms| ms as i64),
                    record.error,
                    record.delivery_status,
                    record.skipped_count as i64,
                ],
            )
            .map_err(|e| WaseemError::Config(format!("Failed to finalize cron run: {e}")))?;
            Ok(())
        })
        .await
    }

    /// Newest-first run history for one job.
    pub async fn list_runs(
        &self,
        job_id: &str,
        limit: usize,
    ) -> Result<Vec<CronRunRecord>, WaseemError> {
        let job_id = job_id.to_string();
        self.with_conn(move |db| {
            let mut stmt = db
                .prepare(
                    "SELECT run_id, job_id, status, trigger, started_at, finished_at, duration_ms,
                        error, session_id, delivery_status, skipped_count
                     FROM cron_runs WHERE job_id = ?1
                     ORDER BY started_at DESC, rowid DESC LIMIT ?2",
                )
                .map_err(|e| WaseemError::Config(format!("Failed to prepare runs query: {e}")))?;
            let rows = stmt
                .query_map(rusqlite::params![job_id, limit as i64], |row| {
                    let status_text: String = row.get(2)?;
                    let status = RunStatus::from_db(&status_text).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            format!("Unknown cron run status: {status_text}").into(),
                        )
                    })?;
                    let duration_ms = row
                        .get::<_, Option<i64>>(6)?
                        .map(u64::try_from)
                        .transpose()
                        .map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                6,
                                rusqlite::types::Type::Integer,
                                Box::new(error),
                            )
                        })?;
                    let skipped_count = u64::try_from(row.get::<_, i64>(10)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            10,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?;
                    Ok(CronRunRecord {
                        run_id: row.get(0)?,
                        job_id: row.get(1)?,
                        status,
                        trigger: row.get(3)?,
                        started_at: parse_stored_date(row, 4)?.ok_or(
                            rusqlite::Error::InvalidColumnType(
                                4,
                                "started_at".into(),
                                rusqlite::types::Type::Null,
                            ),
                        )?,
                        finished_at: parse_stored_date(row, 5)?,
                        duration_ms,
                        error: row.get(7)?,
                        session_id: row.get(8)?,
                        delivery_status: row.get(9)?,
                        skipped_count,
                    })
                })
                .map_err(|e| WaseemError::Config(format!("Runs query failed: {e}")))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| WaseemError::Config(format!("Run row parsing failed: {e}")))?;
            Ok(rows)
        })
        .await
    }

    /// Keep only the newest `MAX_RUN_RECORDS_PER_JOB` runs for one job.
    pub async fn prune_runs(&self, job_id: &str) -> Result<(), WaseemError> {
        let job_id = job_id.to_string();
        self.with_conn(move |db| {
            db.execute(
                "DELETE FROM cron_runs WHERE job_id = ?1 AND run_id NOT IN (
                    SELECT run_id FROM cron_runs WHERE job_id = ?1
                    ORDER BY started_at DESC, rowid DESC LIMIT ?2
                 )",
                rusqlite::params![job_id, MAX_RUN_RECORDS_PER_JOB as i64],
            )
            .map_err(|e| WaseemError::Config(format!("Failed to prune cron runs: {e}")))?;
            Ok(())
        })
        .await
    }

    /// Mark runs left in `running` state by a previous process as `interrupted`.
    pub async fn mark_interrupted_runs(&self, now: DateTime<Utc>) -> Result<usize, WaseemError> {
        self.with_conn(move |db| {
            let changed = db
                .execute(
                    "UPDATE cron_runs SET status = 'interrupted', finished_at = ?1,
                        error = COALESCE(error, 'Gateway stopped before this run finished')
                     WHERE status = 'running'",
                    [now.to_rfc3339()],
                )
                .map_err(|e| {
                    WaseemError::Config(format!("Failed to mark interrupted runs: {e}"))
                })?;
            Ok(changed)
        })
        .await
    }
}

fn parse_stored_date(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<DateTime<Utc>>> {
    row.get::<_, Option<String>>(index)?
        .map(|value| {
            value.parse::<DateTime<Utc>>().map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
}

/// Input for creating a new job.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateJobInput {
    pub name: String,
    pub schedule: String,
    pub prompt: String,
    #[serde(default)]
    pub trigger: JobTrigger,
    pub model: Option<String>,
    pub channel: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Input for updating a job.
///
/// `model` and `channel` distinguish an omitted key (leave unchanged) from an
/// explicit `null` (clear the field) from a string (set the field).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateJobInput {
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub prompt: Option<String>,
    pub enabled: Option<bool>,
    pub trigger: Option<JobTrigger>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub channel: Option<Option<String>>,
}

#[derive(Debug, Clone)]
enum JobCommand {
    Run { job_id: JobId, run_id: String },
    Stop,
}

#[derive(Debug, Clone, Copy)]
enum RunSource {
    Schedule {
        scheduled_for: Option<DateTime<Utc>>,
    },
    Manual,
}

impl RunSource {
    fn as_str(self) -> &'static str {
        match self {
            RunSource::Schedule { .. } => "schedule",
            RunSource::Manual => "manual",
        }
    }
    fn scheduled_for(self) -> Option<DateTime<Utc>> {
        match self {
            RunSource::Schedule { scheduled_for } => scheduled_for,
            RunSource::Manual => None,
        }
    }
    fn is_schedule(self) -> bool {
        matches!(self, RunSource::Schedule { .. })
    }
}

struct CronCore {
    store: Arc<CronStore>,
    jobs: Arc<RwLock<HashMap<JobId, CronJob>>>,
    /// Jobs with a run task currently active (overlap guard, RAII).
    active: Arc<StdMutex<HashSet<JobId>>>,
    /// Serializes job mutations (create/update/delete/run-start bookkeeping).
    mutations: tokio::sync::Mutex<()>,
    redaction_secrets: Vec<String>,
    max_concurrent_jobs: usize,
}

impl CronCore {
    fn scrub(&self, text: &str) -> String {
        let scrubbed = waseemos_utils::secrets::scrub_secrets(
            text,
            self.redaction_secrets.iter().map(String::as_str),
        );
        let scrubbed = waseemos_utils::secrets::scrub_telegram_token_urls(&scrubbed);
        if scrubbed.chars().count() > MAX_ERROR_CHARS {
            let mut truncated: String = scrubbed.chars().take(MAX_ERROR_CHARS).collect();
            truncated.push('…');
            truncated
        } else {
            scrubbed
        }
    }
}

/// RAII guard marking a job id as having an active run.
struct OverlapGuard {
    active: Arc<StdMutex<HashSet<JobId>>>,
    job_id: JobId,
}

impl OverlapGuard {
    fn try_acquire(active: &Arc<StdMutex<HashSet<JobId>>>, job_id: &str) -> Option<Self> {
        let mut set = active.lock().ok()?;
        if !set.insert(job_id.to_string()) {
            return None;
        }
        Some(Self {
            active: active.clone(),
            job_id: job_id.to_string(),
        })
    }
}

impl Drop for OverlapGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.active.lock() {
            set.remove(&self.job_id);
        }
    }
}

/// Cron service managing scheduled jobs.
pub struct CronService {
    core: Arc<CronCore>,
    command_tx: StdMutex<mpsc::Sender<JobCommand>>,
    worker: StdMutex<Option<JoinHandle<()>>>,
    cancel: watch::Sender<bool>,
    /// `false` when `WASEEMOS_SKIP_CRON=1`: execution is disabled, data stays visible.
    enabled: bool,
    running: AtomicBool,
}

impl CronService {
    /// Create a new cron service (reads `WASEEMOS_SKIP_CRON`).
    pub fn new(store_path: &str) -> Result<Self, WaseemError> {
        Self::with_options(
            store_path,
            DEFAULT_MAX_CONCURRENT_JOBS,
            Vec::new(),
            waseemos_config::env_compat::var(SKIP_CRON_ENV).unwrap_or_default() != "1",
        )
    }

    /// Create a service with an explicit concurrency limit, redaction secrets
    /// and scheduling-enabled flag.
    pub fn with_options(
        store_path: &str,
        max_concurrent_jobs: usize,
        redaction_secrets: Vec<String>,
        scheduling_enabled: bool,
    ) -> Result<Self, WaseemError> {
        if !(1..=MAX_CONCURRENT_JOBS_LIMIT).contains(&max_concurrent_jobs) {
            return Err(WaseemError::Config(format!(
                "Cron max_concurrent_jobs must be 1..{MAX_CONCURRENT_JOBS_LIMIT}"
            )));
        }
        let store = Arc::new(CronStore::new(store_path)?);
        // The initial channel has no worker; `start` installs a fresh sender
        // paired with the receiver handed to the worker task.
        let (command_tx, _) = mpsc::channel(COMMAND_CHANNEL_CAPACITY);
        let (cancel, _) = watch::channel(false);
        Ok(Self {
            core: Arc::new(CronCore {
                store,
                jobs: Arc::new(RwLock::new(HashMap::new())),
                active: Arc::new(StdMutex::new(HashSet::new())),
                mutations: tokio::sync::Mutex::new(()),
                redaction_secrets,
                max_concurrent_jobs,
            }),
            command_tx: StdMutex::new(command_tx),
            worker: StdMutex::new(None),
            cancel,
            enabled: scheduling_enabled,
            running: AtomicBool::new(false),
        })
    }

    /// Create with in-memory store for testing.
    pub fn new_in_memory() -> Result<Self, WaseemError> {
        Self::new(":memory:")
    }

    /// Whether scheduling/execution is enabled (`WASEEMOS_SKIP_CRON` unset).
    pub fn scheduling_enabled(&self) -> bool {
        self.enabled
    }

    /// Start the cron service: load persisted jobs (isolating bad rows),
    /// mark interrupted runs, then spawn the scheduler worker unless disabled.
    pub async fn start(&self, executor: JobExecutor) -> Result<(), WaseemError> {
        if self.running.load(Ordering::SeqCst) {
            return Err(WaseemError::Config("Cron worker is already running".into()));
        }
        let now = Utc::now();
        let loaded = self.core.store.load_all().await?;
        let mut jobs = HashMap::new();
        for mut job in loaded {
            let mut dirty = false;
            if job.trigger == JobTrigger::Event {
                job.enabled = false;
                job.next_run = None;
                if job.last_error.as_deref() != Some(EVENT_TRIGGER_UNSUPPORTED) {
                    job.last_error = Some(EVENT_TRIGGER_UNSUPPORTED.into());
                }
                dirty = true;
                error!(job_id = %job.id, "Cron job disabled: event triggers are not supported");
            } else {
                match parse_schedule(&job.schedule) {
                    Err(error) => {
                        let message = format!("Invalid persisted schedule: {error}");
                        job.enabled = false;
                        job.next_run = None;
                        job.last_error = Some(message.clone());
                        dirty = true;
                        error!(job_id = %job.id, name = %job.name, %message, "Cron job disabled: invalid persisted schedule");
                    }
                    Ok(schedule) => match schedule.after(&now).next() {
                        None => {
                            let message = "Cron schedule never occurs after now".to_string();
                            job.enabled = false;
                            job.next_run = None;
                            job.last_error = Some(message.clone());
                            dirty = true;
                            error!(job_id = %job.id, name = %job.name, %message, "Cron job disabled");
                        }
                        Some(first_future) => {
                            if job.enabled {
                                match job.next_run {
                                    Some(next) if next > now => {}
                                    Some(next) => {
                                        let (advanced, skipped) =
                                            advance_next_run(&schedule, next, now);
                                        job.next_run = Some(advanced.unwrap_or(first_future));
                                        job.skipped_count =
                                            job.skipped_count.saturating_add(skipped);
                                        dirty = true;
                                        if skipped > 0 {
                                            info!(job_id = %job.id, skipped, "Skipped missed cron occurrences while offline");
                                        }
                                    }
                                    None => {
                                        job.next_run = Some(first_future);
                                        dirty = true;
                                    }
                                }
                            } else if job.next_run.is_some() {
                                job.next_run = None;
                                dirty = true;
                            }
                        }
                    },
                }
            }
            if dirty {
                if let Err(error) = self.core.store.save(&job).await {
                    error!(job_id = %job.id, %error, "Could not persist cron job startup repair");
                }
            }
            jobs.insert(job.id.clone(), job);
        }
        let count = jobs.len();
        *self.core.jobs.write().await = jobs;
        let interrupted = self.core.store.mark_interrupted_runs(now).await?;
        if interrupted > 0 {
            warn!(interrupted, "Marked cron runs interrupted after restart");
        }
        if !self.enabled {
            info!("Cron scheduling disabled by {SKIP_CRON_ENV}=1; {count} jobs loaded read-only");
            return Ok(());
        }
        let (command_tx, command_rx) = mpsc::channel(COMMAND_CHANNEL_CAPACITY);
        *self
            .command_tx
            .lock()
            .map_err(|_| WaseemError::Config("Cron command sender lock poisoned".into()))? =
            command_tx;
        let cancel_rx = self.cancel.subscribe();
        self.cancel.send_replace(false);
        let worker = tokio::spawn(worker_loop(
            self.core.clone(),
            executor,
            command_rx,
            cancel_rx,
            self.cancel.clone(),
        ));
        *self
            .worker
            .lock()
            .map_err(|_| WaseemError::Config("Cron worker lock poisoned".into()))? = Some(worker);
        self.running.store(true, Ordering::SeqCst);
        info!("Cron service started with {count} jobs");
        Ok(())
    }

    /// Stop the scheduler worker and cancel active runs. Session state for a
    /// cancelled run is finalized by the gateway's run writer.
    pub async fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        let handle = self.worker.lock().ok().and_then(|mut guard| guard.take());
        if let Some(mut handle) = handle {
            self.cancel.send_replace(true);
            if let Ok(tx) = self.command_tx.lock() {
                let _ = tx.try_send(JobCommand::Stop);
            }
            if tokio::time::timeout(Duration::from_secs(10), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
                let _ = handle.await;
            }
        }
    }

    /// Add a validated job (persisted before it becomes visible in memory).
    pub async fn add_job(&self, input: CreateJobInput) -> Result<CronJob, WaseemError> {
        let _mutation = self.core.mutations.lock().await;
        let now = Utc::now();
        input.trigger.validate_supported()?;
        validate_name(&input.name)?;
        validate_prompt(&input.prompt)?;
        validate_model_opt(input.model.as_deref())?;
        validate_channel_syntax(input.channel.as_deref())?;
        let schedule = parse_schedule(&input.schedule)?;
        let next = schedule
            .after(&now)
            .next()
            .ok_or_else(|| WaseemError::Config("Cron schedule never occurs after now".into()))?;
        if !self.enabled && input.enabled {
            return Err(WaseemError::Config(format!(
                "{SKIP_CRON_ERROR}; create the job with enabled:false to store it without scheduling"
            )));
        }
        let job = CronJob {
            id: Uuid::new_v4().to_string(),
            name: input.name.trim().to_string(),
            schedule: input.schedule.trim().to_string(),
            prompt: input.prompt,
            trigger: input.trigger,
            enabled: input.enabled,
            model: input.model,
            channel: input.channel,
            created_at: now,
            last_run: None,
            next_run: input.enabled.then_some(next),
            run_count: 0,
            last_error: None,
            skipped_count: 0,
        };
        self.core.store.save(&job).await?;
        self.core
            .jobs
            .write()
            .await
            .insert(job.id.clone(), job.clone());
        info!(job_id = %job.id, "Added cron job '{}'", job.name);
        Ok(job)
    }

    /// Update a job; omitted fields stay unchanged, explicit `null` clears
    /// `model`/`channel`, and re-enabling/schedule changes recompute `next_run`
    /// from `now` (never an overdue backlog).
    pub async fn update_job(
        &self,
        job_id: &str,
        input: UpdateJobInput,
    ) -> Result<CronJob, WaseemError> {
        let _mutation = self.core.mutations.lock().await;
        let current = self
            .core
            .jobs
            .read()
            .await
            .get(job_id)
            .cloned()
            .ok_or_else(|| WaseemError::Config(format!("Job not found: {job_id}")))?;
        let now = Utc::now();
        let mut job = current;
        if let Some(name) = input.name {
            validate_name(&name)?;
            job.name = name.trim().to_string();
        }
        if let Some(prompt) = input.prompt {
            validate_prompt(&prompt)?;
            job.prompt = prompt;
        }
        if let Some(trigger) = input.trigger {
            trigger.validate_supported()?;
            job.trigger = trigger;
        }
        if let Some(model) = input.model {
            match model {
                Some(model) => {
                    validate_model_opt(Some(&model))?;
                    job.model = Some(model);
                }
                None => job.model = None,
            }
        }
        if let Some(channel) = input.channel {
            match channel {
                Some(channel) => {
                    validate_channel_syntax(Some(&channel))?;
                    job.channel = Some(channel);
                }
                None => job.channel = None,
            }
        }
        let mut schedule_changed = false;
        if let Some(schedule) = input.schedule {
            let parsed = parse_schedule(&schedule)?;
            if parsed.after(&now).next().is_none() {
                return Err(WaseemError::Config(
                    "Cron schedule never occurs after now".into(),
                ));
            }
            job.schedule = schedule.trim().to_string();
            schedule_changed = true;
        }
        let was_enabled = job.enabled;
        if let Some(enabled) = input.enabled {
            job.enabled = enabled;
        }
        if !self.enabled && job.enabled {
            return Err(WaseemError::Config(format!(
                "{SKIP_CRON_ERROR}; jobs cannot be enabled while scheduling is disabled"
            )));
        }
        let parsed = parse_schedule(&job.schedule)?;
        if !job.enabled {
            job.next_run = None;
        } else if schedule_changed || !was_enabled || job.next_run.is_none() {
            job.next_run = parsed.after(&now).next();
        }
        self.core.store.save(&job).await?;
        self.core
            .jobs
            .write()
            .await
            .insert(job.id.clone(), job.clone());
        info!(job_id = %job.id, "Updated cron job '{}'", job.name);
        Ok(job)
    }

    /// Remove a job and its run history. Returns whether it existed.
    pub async fn remove_job(&self, job_id: &str) -> Result<bool, WaseemError> {
        let _mutation = self.core.mutations.lock().await;
        let removed_from_map = self.core.jobs.write().await.remove(job_id).is_some();
        let removed_from_store = self.core.store.delete(job_id).await?;
        let existed = removed_from_map || removed_from_store;
        if existed {
            info!(job_id, "Removed cron job");
        }
        Ok(existed)
    }

    /// Get all jobs in deterministic creation order.
    pub async fn list_jobs(&self, include_disabled: bool) -> Vec<CronJob> {
        let mut jobs: Vec<CronJob> = self
            .core
            .jobs
            .read()
            .await
            .values()
            .filter(|job| include_disabled || job.enabled)
            .cloned()
            .collect();
        jobs.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        jobs
    }

    /// Get a single job.
    pub async fn get_job(&self, job_id: &str) -> Option<CronJob> {
        self.core.jobs.read().await.get(job_id).cloned()
    }

    /// Newest-first persisted run history for a job.
    pub async fn runs(
        &self,
        job_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<CronRunRecord>, WaseemError> {
        if !self.core.jobs.read().await.contains_key(job_id) {
            return Err(WaseemError::Config(format!("Job not found: {job_id}")));
        }
        let limit = limit
            .unwrap_or(DEFAULT_RUNS_QUERY_LIMIT)
            .clamp(1, MAX_RUNS_QUERY_LIMIT);
        self.core.store.list_runs(job_id, limit).await
    }

    /// Queue a manual run and return the minted `run_id`. Never blocks on the
    /// worker: a full command queue answers with an explicit overload error.
    pub async fn run_job_now(&self, job_id: &str) -> Result<String, WaseemError> {
        if !self.enabled {
            return Err(WaseemError::Config(SKIP_CRON_ERROR.into()));
        }
        if !self.running.load(Ordering::SeqCst) {
            return Err(WaseemError::Config("Cron scheduler is not running".into()));
        }
        if !self.core.jobs.read().await.contains_key(job_id) {
            return Err(WaseemError::Config(format!("Unknown cron job: {job_id}")));
        }
        let run_id = Uuid::new_v4().to_string();
        let sender = self
            .command_tx
            .lock()
            .map_err(|_| WaseemError::Config("Cron command sender lock poisoned".into()))?
            .clone();
        match sender.try_send(JobCommand::Run {
            job_id: job_id.to_string(),
            run_id: run_id.clone(),
        }) {
            Ok(()) => Ok(run_id),
            Err(mpsc::error::TrySendError::Full(_)) => Err(WaseemError::Overloaded(
                "Cron command queue is full; retry shortly".into(),
            )),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                Err(WaseemError::Config("Cron scheduler is not running".into()))
            }
        }
    }

    /// Test helper: create a stored one-shot job and queue it immediately.
    #[cfg(test)]
    pub async fn wake(&self, text: &str) -> Result<CronJob, WaseemError> {
        let job = self
            .add_job(CreateJobInput {
                name: "Wakeup".into(),
                schedule: "0 * * * * * *".into(),
                prompt: text.into(),
                trigger: JobTrigger::OneShot,
                model: None,
                channel: None,
                enabled: false,
            })
            .await?;
        self.run_job_now(&job.id).await?;
        Ok(job)
    }
}

impl Drop for CronService {
    fn drop(&mut self) {
        self.cancel.send_replace(true);
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(worker) = guard.take() {
                worker.abort();
            }
        }
    }
}

async fn wait_cancelled(cancel: &mut watch::Receiver<bool>) {
    if *cancel.borrow() {
        return;
    }
    while cancel.changed().await.is_ok() {
        if *cancel.borrow() {
            return;
        }
    }
}

async fn worker_loop(
    core: Arc<CronCore>,
    executor: JobExecutor,
    mut command_rx: mpsc::Receiver<JobCommand>,
    mut cancel_rx: watch::Receiver<bool>,
    cancel_tx: watch::Sender<bool>,
) {
    let semaphore = Arc::new(Semaphore::new(core.max_concurrent_jobs));
    let mut tasks: JoinSet<()> = JoinSet::new();
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => {
                let now = Utc::now();
                let due: Vec<(JobId, Option<DateTime<Utc>>)> = {
                    let jobs = core.jobs.read().await;
                    jobs.values()
                        .filter(|job| job.is_due(now))
                        .map(|job| (job.id.clone(), job.next_run))
                        .collect()
                };
                for (job_id, scheduled_for) in due {
                    let run_id = Uuid::new_v4().to_string();
                    tasks.spawn(run_job_task(
                        core.clone(),
                        executor.clone(),
                        semaphore.clone(),
                        job_id,
                        run_id,
                        RunSource::Schedule { scheduled_for },
                        cancel_tx.subscribe(),
                    ));
                }
            }
            command = command_rx.recv() => {
                match command {
                    Some(JobCommand::Run { job_id, run_id }) => {
                        tasks.spawn(run_job_task(
                            core.clone(),
                            executor.clone(),
                            semaphore.clone(),
                            job_id,
                            run_id,
                            RunSource::Manual,
                            cancel_tx.subscribe(),
                        ));
                    }
                    Some(JobCommand::Stop) | None => break,
                }
            }
            _ = wait_cancelled(&mut cancel_rx) => break,
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    // Signal active runs and give them a bounded window to finalize sessions
    // before aborting whatever is left.
    let _ = cancel_tx.send(true);
    let drain = async { while tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(STOP_DRAIN_TIMEOUT, drain)
        .await
        .is_err()
    {
        warn!("Cron runs did not stop within the drain window; aborting remaining tasks");
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
    info!("Cron service worker stopped");
}

async fn run_job_task(
    core: Arc<CronCore>,
    executor: JobExecutor,
    semaphore: Arc<Semaphore>,
    job_id: JobId,
    run_id: String,
    source: RunSource,
    mut cancel: watch::Receiver<bool>,
) {
    let Some(overlap_guard) = OverlapGuard::try_acquire(&core.active, &job_id) else {
        record_skipped_occurrence(&core, &job_id, &run_id, source).await;
        return;
    };
    // Global concurrency slot; a stop request while waiting cancels the run
    // before it ever starts.
    let permit = tokio::select! {
        biased;
        permit = semaphore.clone().acquire_owned() => match permit {
            Ok(permit) => permit,
            Err(_) => return,
        },
        _ = wait_cancelled(&mut cancel) => return,
    };
    let Some(current) = core.jobs.read().await.get(&job_id).cloned() else {
        return;
    };
    if source.is_schedule() && !current.is_due(Utc::now()) {
        // Updated/disabled between the tick and admission: skip quietly.
        return;
    }
    let started_at = Utc::now();
    let Some(job) = prepare_run_start(&core, &job_id, source, started_at).await else {
        return;
    };
    let session_id = format!("cron:{job_id}");
    let mut record = CronRunRecord {
        run_id: run_id.clone(),
        job_id: job_id.clone(),
        status: RunStatus::Running,
        trigger: source.as_str().into(),
        started_at,
        finished_at: None,
        duration_ms: None,
        error: None,
        session_id: Some(session_id),
        delivery_status: None,
        skipped_count: 0,
    };
    if let Err(error) = core.store.insert_run(&record).await {
        error!(job_id = %job_id, %error, "Could not persist cron run start");
    }
    let context = JobRunContext {
        run_id: run_id.clone(),
        job_id: job_id.clone(),
        cancel: cancel.clone(),
    };
    let execution = std::panic::AssertUnwindSafe(executor(job.clone(), context)).catch_unwind();
    tokio::pin!(execution);
    let mut cancelled = false;
    let mut outcome: Option<Result<JobOutcome, WaseemError>> = tokio::select! {
        biased;
        result = &mut execution => Some(match result {
            Ok(result) => result,
            Err(_) => Err(WaseemError::Agent("Cron executor panicked".into())),
        }),
        _ = wait_cancelled(&mut cancel) => {
            cancelled = true;
            None
        }
    };
    if cancelled {
        // Do not drop the executor here: its session writer only saves once the
        // executor future is released, so dropping it would finalize the run
        // record while the session it refers to was never written. Gateway
        // shutdown aborts the run, so let it return by itself within a bounded
        // grace period (below the stop drain timeout) and persist its session.
        outcome = Some(
            match tokio::time::timeout(CANCEL_GRACE, &mut execution).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(WaseemError::Agent("Cron executor panicked".into())),
                Err(_) => Err(WaseemError::Agent(
                    "Cron run cancelled: scheduler stopped".into(),
                )),
            },
        );
    }
    let outcome = outcome.unwrap_or_else(|| {
        Err(WaseemError::Agent(
            "Cron run cancelled: scheduler stopped".into(),
        ))
    });
    let finished_at = Utc::now();
    let duration_ms = (finished_at - started_at).num_milliseconds().max(0) as u64;
    let (status, error_text, delivery_status, delivery_error) = match &outcome {
        Ok(outcome) => (
            RunStatus::Success,
            None,
            outcome.delivery_status.clone(),
            outcome
                .delivery_error
                .as_deref()
                .map(|error| core.scrub(error)),
        ),
        Err(error) => {
            let text = core.scrub(&error.to_string());
            // Gateway shutdown aborts active runs before the cron stop signal is
            // set, so this task usually observes the execution end with the
            // gateway's own abort/shutdown error rather than via the cancel
            // branch. Any of the three means the run was cancelled, not failed.
            let status = if cancelled
                || *cancel.borrow()
                || matches!(error, WaseemError::Agent(text) if text == crate::runtime::RUN_ABORTED_ERROR)
                || matches!(error, WaseemError::Gateway(text) if text == crate::runtime::SHUTTING_DOWN_ERROR)
            {
                RunStatus::Cancelled
            } else {
                RunStatus::Error
            };
            (status, Some(text), None, None)
        }
    };
    record.finished_at = Some(finished_at);
    record.duration_ms = Some(duration_ms);
    record.error = error_text.clone();
    record.delivery_status = delivery_status.clone();
    // Finalize job state without holding the jobs lock across an await.
    {
        let _mutation = core.mutations.lock().await;
        let updated = {
            let mut jobs = core.jobs.write().await;
            jobs.get_mut(&job_id).map(|current| {
                current.last_error = match (&error_text, &delivery_error) {
                    (Some(error), _) => Some(error.clone()),
                    (None, Some(error)) => Some(format!("Delivery failed: {error}")),
                    (None, None) => None,
                };
                if current.trigger == JobTrigger::OneShot {
                    current.enabled = false;
                    current.next_run = None;
                }
                current.clone()
            })
        };
        if let Some(job) = updated {
            if let Err(error) = core.store.save(&job).await {
                error!(job_id = %job_id, %error, "Could not persist cron job after run");
            }
        }
    }
    if let Err(error) = core.store.prune_runs(&job_id).await {
        warn!(job_id = %job_id, %error, "Could not prune cron run history");
    }
    // Release the job before the run record says it has finished. A record that
    // reads `success` while the overlap guard is still held made an immediate
    // `cron.run` for the same job fail as "previous run still running" even
    // though the previous run had completed its work.
    drop(permit);
    drop(overlap_guard);
    record.status = status;
    if let Err(error) = core.store.finish_run(&record).await {
        error!(job_id = %job_id, %error, "Could not persist cron run result");
    }
}

/// Persist the start of a run: `last_run`, `run_count += 1`, and for scheduled
/// runs advance `next_run` to the first future occurrence (recording skipped
/// missed intervals). Returns the updated job when it still exists.
async fn prepare_run_start(
    core: &Arc<CronCore>,
    job_id: &str,
    source: RunSource,
    now: DateTime<Utc>,
) -> Option<CronJob> {
    let _mutation = core.mutations.lock().await;
    let updated = {
        let mut jobs = core.jobs.write().await;
        let current = jobs.get_mut(job_id)?;
        current.last_run = Some(now);
        current.run_count = current.run_count.saturating_add(1);
        if source.is_schedule() {
            if let Ok(schedule) = parse_schedule(&current.schedule) {
                let from = source.scheduled_for().or(current.next_run).unwrap_or(now);
                let (next, skipped) = advance_next_run(&schedule, from, now);
                current.next_run = next;
                current.skipped_count = current.skipped_count.saturating_add(skipped);
            }
        }
        current.clone()
    };
    if let Err(error) = core.store.save(&updated).await {
        error!(job_id, %error, "Could not persist cron run start");
        return None;
    }
    Some(updated)
}

/// Record a skipped occurrence when the previous run of the same job is still
/// active. The occurrence is never retried and `next_run` moves past `now`.
async fn record_skipped_occurrence(
    core: &Arc<CronCore>,
    job_id: &str,
    run_id: &str,
    source: RunSource,
) {
    let now = Utc::now();
    let _mutation = core.mutations.lock().await;
    let updated = {
        let mut jobs = core.jobs.write().await;
        jobs.get_mut(job_id).map(|job| {
            job.skipped_count = job.skipped_count.saturating_add(1);
            if source.is_schedule() {
                if let Ok(schedule) = parse_schedule(&job.schedule) {
                    job.next_run = schedule.after(&now).next();
                }
            }
            job.clone()
        })
    };
    let Some(job) = updated else {
        return;
    };
    if let Err(error) = core.store.save(&job).await {
        error!(job_id, %error, "Could not persist skipped cron occurrence");
    }
    let record = CronRunRecord {
        run_id: run_id.to_string(),
        job_id: job_id.to_string(),
        status: RunStatus::Skipped,
        trigger: source.as_str().into(),
        started_at: now,
        finished_at: Some(now),
        duration_ms: Some(0),
        error: Some("previous run still running".into()),
        session_id: Some(format!("cron:{job_id}")),
        delivery_status: None,
        skipped_count: 0,
    };
    if let Err(error) = core.store.insert_run(&record).await {
        error!(job_id, %error, "Could not record skipped cron run");
    }
    if let Err(error) = core.store.prune_runs(job_id).await {
        warn!(job_id, %error, "Could not prune cron run history");
    }
    info!(
        job_id,
        "Skipped cron occurrence: previous run still running"
    );
}

fn validate_name(name: &str) -> Result<(), WaseemError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_JOB_NAME_CHARS {
        return Err(WaseemError::Config(format!(
            "Cron job name must be 1..{MAX_JOB_NAME_CHARS} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(WaseemError::Config(
            "Cron job name must not contain control characters".into(),
        ));
    }
    Ok(())
}

fn validate_prompt(prompt: &str) -> Result<(), WaseemError> {
    if prompt.trim().is_empty() {
        return Err(WaseemError::Config(
            "Cron job prompt must not be empty".into(),
        ));
    }
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err(WaseemError::Config(format!(
            "Cron job prompt exceeds {MAX_PROMPT_BYTES} bytes"
        )));
    }
    Ok(())
}

fn validate_model_opt(model: Option<&str>) -> Result<(), WaseemError> {
    if let Some(model) = model {
        if model.trim().is_empty()
            || model.chars().count() > MAX_MODEL_CHARS
            || model.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(WaseemError::Config(
                "Cron job model must be a non-empty provider/model identifier or configured alias"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Validate `channel:target` syntax. Adapter registration is checked by the
/// gateway layer; connection state is re-checked by the executor before the
/// model call.
pub fn validate_channel_syntax(
    channel: Option<&str>,
) -> Result<Option<(ChannelKind, String)>, WaseemError> {
    let Some(channel) = channel else {
        return Ok(None);
    };
    let (name, target) = channel
        .split_once(':')
        .ok_or_else(|| WaseemError::Config("Cron channel must use channel:target syntax".into()))?;
    let target = target.trim();
    if name.trim().is_empty() || target.is_empty() {
        return Err(WaseemError::Config(
            "Cron channel must use channel:target syntax".into(),
        ));
    }
    let kind = ChannelKind::from_name(name.trim()).ok_or_else(|| {
        WaseemError::Config(format!(
            "Unknown channel '{}' in cron channel target",
            name.trim()
        ))
    })?;
    Ok(Some((kind, target.to_string())))
}

fn parse_schedule(expression: &str) -> Result<Schedule, WaseemError> {
    let expression = expression.trim();
    if expression.is_empty() {
        return Err(WaseemError::Config("Invalid cron schedule: empty".into()));
    }
    let normalized = if expression.split_whitespace().count() == 5 {
        format!("0 {expression}")
    } else {
        expression.to_string()
    };
    Schedule::from_str(&normalized)
        .map_err(|error| WaseemError::Config(format!("Invalid cron schedule: {error}")))
}

/// First occurrence strictly after `now` plus how many occurrences strictly
/// after `from_due` (the occurrence being handled) and at or before `now` were
/// missed. Bounded so a pathological 1-second schedule over a long downtime
/// cannot spin the scheduler.
fn advance_next_run(
    schedule: &Schedule,
    from_due: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (Option<DateTime<Utc>>, u64) {
    let next = schedule.after(&now).next();
    let mut skipped = 0u64;
    let mut cursor = schedule.after(&from_due).next();
    for _ in 0..100_000 {
        let Some(candidate) = cursor else {
            break;
        };
        if candidate > now {
            break;
        }
        skipped = skipped.saturating_add(1);
        cursor = schedule.after(&candidate).next();
    }
    (next, skipped)
}

/// Trim a `cron:<job_id>` session to a bounded whole-turn window
/// (`CRON_SESSION_MAX_MESSAGES`). System messages and the newest indivisible
/// turn are always preserved; tool_use/tool_result pairs are never split.
/// Returns `true` when messages were removed.
pub fn trim_cron_session_messages(messages: &mut Vec<ChatMessage>) -> bool {
    if messages.len() <= CRON_SESSION_MAX_MESSAGES {
        return false;
    }
    let before = messages.len();
    match waseemos_agent::Compaction::compact_history(messages, CRON_SESSION_MAX_MESSAGES) {
        Ok(compacted) => *messages = compacted,
        Err(_) => {
            // The newest turn alone exceeds the window: keep it whole.
            let start = messages
                .iter()
                .rposition(|message| message.role == MessageRole::User)
                .unwrap_or(0);
            let mut kept: Vec<ChatMessage> = messages
                .iter()
                .filter(|message| message.role == MessageRole::System)
                .cloned()
                .collect();
            kept.extend(messages[start..].iter().cloned());
            *messages = kept;
        }
    }
    messages.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn noop_executor() -> JobExecutor {
        Arc::new(|_, _| Box::pin(async { Ok(JobOutcome::default()) }))
    }

    async fn wait_for_runs(
        service: &CronService,
        job_id: &str,
        count: usize,
        timeout: Duration,
    ) -> Vec<CronRunRecord> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let runs = service.runs(job_id, Some(50)).await.unwrap_or_default();
            if runs.len() >= count
                && runs
                    .iter()
                    .take(count)
                    .all(|run| run.status != RunStatus::Running)
            {
                return runs;
            }
            if tokio::time::Instant::now() >= deadline {
                return runs;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn corrupt_persisted_metadata_is_rejected_instead_of_invented() {
        for (column, invalid) in [
            ("created_at", "not-a-date"),
            ("last_run", "bad"),
            ("trigger_type", "unknown"),
            ("run_count", "-1"),
            ("skipped_count", "-1"),
        ] {
            let store = CronStore::new(":memory:").unwrap();
            let job =
                CronJob::new("metadata".into(), "0 * * * * *".into(), "prompt".into()).unwrap();
            store.save(&job).await.unwrap();
            store
                .db
                .lock()
                .unwrap()
                .execute(&format!("UPDATE cron_jobs SET {column} = ?1"), [invalid])
                .unwrap();
            assert!(store.load_all().await.is_err(), "{column}");
        }
    }

    #[tokio::test]
    async fn concurrent_store_operations_keep_sqlite_rows_consistent() {
        let store = Arc::new(CronStore::new(":memory:").unwrap());
        let jobs = (0..64)
            .map(|index| {
                CronJob::new(
                    format!("concurrent-{index}"),
                    "0 * * * * *".into(),
                    "fixture prompt".into(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();

        let saves = jobs.iter().map(|job| {
            let store = store.clone();
            let job = job.clone();
            async move { store.save(&job).await }
        });
        for result in futures_util::future::join_all(saves).await {
            result.unwrap();
        }
        let loaded = store.load_all().await.unwrap();
        assert_eq!(loaded.len(), jobs.len());

        let deletes = jobs.iter().map(|job| {
            let store = store.clone();
            let id = job.id.clone();
            async move { store.delete(&id).await }
        });
        for result in futures_util::future::join_all(deletes).await {
            assert!(result.unwrap());
        }
        assert!(store.load_all().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn callback_effect_and_failure_are_persisted_in_run_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("effect.txt");
        let effect = path.clone();
        let service = CronService::new_in_memory().unwrap();
        service
            .start(Arc::new(move |job, _| {
                let path = effect.clone();
                Box::pin(async move {
                    tokio::fs::write(path, job.prompt).await?;
                    Err(WaseemError::Agent("actual callback failure".into()))
                })
            }))
            .await
            .unwrap();
        let job = service.wake("real callback effect").await.unwrap();
        let runs = wait_for_runs(&service, &job.id, 1, Duration::from_secs(5)).await;
        service.stop().await;
        assert_eq!(
            tokio::fs::read_to_string(path).await.unwrap(),
            "real callback effect"
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RunStatus::Error);
        assert_eq!(runs[0].trigger, "manual");
        assert!(runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("actual callback failure"));
        assert!(runs[0].finished_at.unwrap() >= runs[0].started_at);
        let stored = service.core.store.load_all().await.unwrap();
        assert_eq!(stored[0].run_count, 1);
        assert!(!stored[0].enabled);
        assert!(stored[0].next_run.is_none());
        assert!(stored[0]
            .last_error
            .as_deref()
            .unwrap()
            .contains("actual callback failure"));
    }

    #[tokio::test]
    async fn deleting_a_running_job_does_not_resurrect_it() {
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let service = CronService::new_in_memory().unwrap();
        let entered = started.clone();
        let finish = release.clone();
        service
            .start(Arc::new(move |_, _| {
                let started = entered.clone();
                let release = finish.clone();
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(JobOutcome::default())
                })
            }))
            .await
            .unwrap();
        let job = service.wake("run then remove").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        assert!(service.remove_job(&job.id).await.unwrap());
        release.notify_one();
        service.stop().await;
        assert!(service.list_jobs(true).await.is_empty());
        assert!(service.core.store.load_all().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn event_trigger_is_rejected_on_create_and_update() {
        let service = CronService::new_in_memory().unwrap();
        let error = service
            .add_job(CreateJobInput {
                name: "event".into(),
                schedule: "0 * * * * *".into(),
                prompt: "hello".into(),
                trigger: JobTrigger::Event,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Event triggers are not supported"));
        let job = service
            .add_job(CreateJobInput {
                name: "ok".into(),
                schedule: "0 * * * * *".into(),
                prompt: "hello".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        let error = service
            .update_job(
                &job.id,
                UpdateJobInput {
                    trigger: Some(JobTrigger::Event),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Event triggers are not supported"));
    }

    #[tokio::test]
    async fn update_distinguishes_omitted_null_and_value() {
        let input: UpdateJobInput = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert!(input.model.is_none() && input.channel.is_none());
        let input: UpdateJobInput =
            serde_json::from_str(r#"{"model":null,"channel":null}"#).unwrap();
        assert_eq!(input.model, Some(None));
        assert_eq!(input.channel, Some(None));
        let input: UpdateJobInput =
            serde_json::from_str(r#"{"model":"openai/gpt-4o","channel":"telegram:42"}"#).unwrap();
        assert_eq!(input.model, Some(Some("openai/gpt-4o".into())));
        assert_eq!(input.channel, Some(Some("telegram:42".into())));

        let service = CronService::new_in_memory().unwrap();
        let job = service
            .add_job(CreateJobInput {
                name: "update".into(),
                schedule: "0 0 * * * *".into(),
                prompt: "hello".into(),
                trigger: JobTrigger::Recurring,
                model: Some("openai/gpt-4o".into()),
                channel: Some("telegram:42".into()),
                enabled: true,
            })
            .await
            .unwrap();
        // Omitted keys leave both fields unchanged.
        let updated = service
            .update_job(
                &job.id,
                UpdateJobInput {
                    name: Some("renamed".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.model.as_deref(), Some("openai/gpt-4o"));
        assert_eq!(updated.channel.as_deref(), Some("telegram:42"));
        // Explicit null clears.
        let updated = service
            .update_job(
                &job.id,
                UpdateJobInput {
                    model: Some(None),
                    channel: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(updated.model.is_none() && updated.channel.is_none());
        // Explicit value sets.
        let updated = service
            .update_job(
                &job.id,
                UpdateJobInput {
                    model: Some(Some("anthropic/claude-sonnet-4-20250514".into())),
                    channel: Some(Some("discord:99".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            updated.model.as_deref(),
            Some("anthropic/claude-sonnet-4-20250514")
        );
        assert_eq!(updated.channel.as_deref(), Some("discord:99"));
        // Invalid channel syntax is rejected before persistence.
        let error = service
            .update_job(
                &job.id,
                UpdateJobInput {
                    channel: Some(Some("not-a-channel:x".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Unknown channel"));
        assert_eq!(
            service.get_job(&job.id).await.unwrap().channel.as_deref(),
            Some("discord:99")
        );
    }

    #[tokio::test]
    async fn startup_isolates_bad_schedule_and_event_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cron.db");
        let service =
            CronService::with_options(&path.to_string_lossy(), 4, Vec::new(), true).unwrap();
        let healthy = service
            .add_job(CreateJobInput {
                name: "healthy".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "healthy".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        let broken = service
            .add_job(CreateJobInput {
                name: "broken".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "broken".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        let event = service
            .add_job(CreateJobInput {
                name: "event".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "event".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        drop(service);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE cron_jobs SET schedule = 'not a cron expression' WHERE id = ?1",
                [&broken.id],
            )
            .unwrap();
            conn.execute(
                "UPDATE cron_jobs SET trigger_type = 'event' WHERE id = ?1",
                [&event.id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO cron_runs (run_id, job_id, status, trigger, started_at) VALUES ('leftover', ?1, 'running', 'manual', ?2)",
                rusqlite::params![healthy.id, Utc::now().to_rfc3339()],
            )
            .unwrap();
        }
        // Fresh service on the same DB starts fine despite the corrupt rows.
        let restarted =
            CronService::with_options(&path.to_string_lossy(), 4, Vec::new(), true).unwrap();
        restarted.start(noop_executor()).await.unwrap();
        let jobs = restarted.list_jobs(true).await;
        assert_eq!(jobs.len(), 3);
        let broken_job = restarted.get_job(&broken.id).await.unwrap();
        assert!(!broken_job.enabled);
        assert!(broken_job
            .last_error
            .as_deref()
            .unwrap()
            .contains("Invalid persisted schedule"));
        assert!(broken_job.next_run.is_none());
        let event_job = restarted.get_job(&event.id).await.unwrap();
        assert!(!event_job.enabled);
        assert_eq!(
            event_job.last_error.as_deref(),
            Some(EVENT_TRIGGER_UNSUPPORTED)
        );
        assert!(restarted.get_job(&healthy.id).await.unwrap().enabled);
        let runs = restarted.runs(&healthy.id, Some(10)).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RunStatus::Interrupted);
        assert!(runs[0].finished_at.is_some());
        // Bad rows were persisted back as disabled.
        let stored = restarted.core.store.load_all().await.unwrap();
        let stored_broken = stored.iter().find(|job| job.id == broken.id).unwrap();
        assert!(!stored_broken.enabled);
        restarted.stop().await;
    }

    #[tokio::test]
    async fn skip_cron_keeps_data_visible_and_refuses_execution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cron.db");
        let normal =
            CronService::with_options(&path.to_string_lossy(), 4, Vec::new(), true).unwrap();
        let existing = normal
            .add_job(CreateJobInput {
                name: "existing".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "existing".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        drop(normal);

        let skipped =
            CronService::with_options(&path.to_string_lossy(), 4, Vec::new(), false).unwrap();
        skipped.start(noop_executor()).await.unwrap();
        let listed = skipped.list_jobs(true).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, existing.id);
        assert!(listed[0].enabled);
        let error = skipped.run_job_now(&existing.id).await.unwrap_err();
        assert!(error.to_string().contains(SKIP_CRON_ERROR));
        let error = skipped
            .add_job(CreateJobInput {
                name: "new-enabled".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "p".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains(SKIP_CRON_ERROR));
        // Disabled jobs can still be stored and listed.
        let stored = skipped
            .add_job(CreateJobInput {
                name: "stored-disabled".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "p".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: false,
            })
            .await
            .unwrap();
        assert!(!stored.enabled && stored.next_run.is_none());
        // Updating an enabled job while staying enabled is refused; disabling works.
        let error = skipped
            .update_job(
                &existing.id,
                UpdateJobInput {
                    prompt: Some("changed".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains(SKIP_CRON_ERROR));
        let disabled = skipped
            .update_job(
                &existing.id,
                UpdateJobInput {
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!disabled.enabled && disabled.next_run.is_none());
        // Delete reports existence truthfully.
        assert!(skipped.remove_job(&stored.id).await.unwrap());
        assert!(!skipped.remove_job(&stored.id).await.unwrap());
        skipped.stop().await;
    }

    #[tokio::test]
    async fn overlapping_run_is_skipped_and_recorded() {
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let service = CronService::new_in_memory().unwrap();
        let entered = started.clone();
        let finish = release.clone();
        service
            .start(Arc::new(move |_, _| {
                let started = entered.clone();
                let release = finish.clone();
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(JobOutcome::default())
                })
            }))
            .await
            .unwrap();
        let job = service
            .add_job(CreateJobInput {
                name: "overlap".into(),
                schedule: "0 0 1 1 *".into(),
                prompt: "p".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        let first_run = service.run_job_now(&job.id).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        // Second manual run while the first is active is recorded as skipped.
        let second_run = service.run_job_now(&job.id).await.unwrap();
        let runs = wait_for_runs(&service, &job.id, 2, Duration::from_secs(5)).await;
        let skipped = runs
            .iter()
            .find(|run| run.run_id == second_run)
            .expect("skipped run recorded");
        assert_eq!(skipped.status, RunStatus::Skipped);
        assert_eq!(skipped.error.as_deref(), Some("previous run still running"));
        let first = runs.iter().find(|run| run.run_id == first_run).unwrap();
        assert_eq!(first.status, RunStatus::Running);
        release.notify_one();
        let runs = wait_for_runs(&service, &job.id, 2, Duration::from_secs(5)).await;
        let first = runs.iter().find(|run| run.run_id == first_run).unwrap();
        assert_eq!(first.status, RunStatus::Success);
        let job = service.get_job(&job.id).await.unwrap();
        assert_eq!(job.skipped_count, 1);
        assert_eq!(job.run_count, 1);
        service.stop().await;
    }

    #[tokio::test]
    async fn overrun_does_not_cause_catch_up_burst() {
        let service = CronService::new_in_memory().unwrap();
        service
            .start(Arc::new(move |_, _| {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(2500)).await;
                    Ok(JobOutcome::default())
                })
            }))
            .await
            .unwrap();
        // Every second; each run takes 2.5 s.
        let job = service
            .add_job(CreateJobInput {
                name: "slow".into(),
                schedule: "* * * * * *".into(),
                prompt: "p".into(),
                trigger: JobTrigger::Recurring,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(5200)).await;
        let current = service.get_job(&job.id).await.unwrap();
        service.stop().await;
        // In ~5.2 s with 2.5 s runs and a 1 s period: at most 2 starts + skips.
        assert!(
            current.run_count <= 2,
            "overrun caused catch-up burst: run_count={}",
            current.run_count
        );
        assert!(current.run_count >= 1);
        assert!(
            current.skipped_count >= 1,
            "missed occurrences should be counted, got {}",
            current.skipped_count
        );
    }

    #[tokio::test]
    async fn one_shot_scheduled_run_fires_once_and_disables() {
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        let service = CronService::new_in_memory().unwrap();
        service
            .start(Arc::new(move |_, _| {
                let counter = counter.clone();
                Box::pin(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(JobOutcome::default())
                })
            }))
            .await
            .unwrap();
        let job = service
            .add_job(CreateJobInput {
                name: "once".into(),
                schedule: "* * * * * *".into(),
                prompt: "p".into(),
                trigger: JobTrigger::OneShot,
                model: None,
                channel: None,
                enabled: true,
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2600)).await;
        let current = service.get_job(&job.id).await.unwrap();
        assert!(!current.enabled, "one-shot must disable after firing");
        assert!(current.next_run.is_none());
        assert_eq!(current.run_count, 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        service.stop().await;
    }

    #[tokio::test]
    async fn run_history_is_pruned_to_retention_limit() {
        let store = CronStore::new(":memory:").unwrap();
        for index in 0..(MAX_RUN_RECORDS_PER_JOB + 12) {
            let started = Utc::now() - chrono::Duration::seconds(1000 - index as i64);
            store
                .insert_run(&CronRunRecord {
                    run_id: format!("run-{index:03}"),
                    job_id: "job".into(),
                    status: RunStatus::Success,
                    trigger: "manual".into(),
                    started_at: started,
                    finished_at: Some(started),
                    duration_ms: Some(1),
                    error: None,
                    session_id: Some("cron:job".into()),
                    delivery_status: None,
                    skipped_count: 0,
                })
                .await
                .unwrap();
        }
        store.prune_runs("job").await.unwrap();
        let runs = store.list_runs("job", 200).await.unwrap();
        assert_eq!(runs.len(), MAX_RUN_RECORDS_PER_JOB);
        assert_eq!(
            runs[0].run_id,
            format!("run-{:03}", MAX_RUN_RECORDS_PER_JOB + 11)
        );
    }

    #[test]
    fn cron_session_trim_keeps_whole_turns_and_tool_pairs() {
        use waseemos_types::message::ContentBlock;
        let mut messages = Vec::new();
        for index in 0..60 {
            messages.push(ChatMessage::user(format!("question {index}")));
            let mut call = ChatMessage::assistant("");
            call.content = vec![ContentBlock::ToolUse {
                id: format!("call_{index}"),
                name: "read".into(),
                input: serde_json::json!({"path": "x"}),
                thought_signature: None,
            }];
            messages.push(call);
            messages.push(ChatMessage::tool_result(
                format!("call_{index}"),
                "result payload",
            ));
            messages.push(ChatMessage::assistant(format!("answer {index}")));
        }
        assert!(messages.len() > CRON_SESSION_MAX_MESSAGES);
        assert!(trim_cron_session_messages(&mut messages));
        assert!(messages.len() <= CRON_SESSION_MAX_MESSAGES);
        assert!(messages.len() >= CRON_SESSION_MAX_MESSAGES - 3);
        // Every tool_use still has its matching tool_result, in order.
        let mut open: Option<String> = None;
        for message in &messages {
            for block in &message.content {
                match block {
                    ContentBlock::ToolUse { id, .. } => {
                        assert!(open.is_none(), "nested tool_use");
                        open = Some(id.clone());
                    }
                    ContentBlock::ToolResult { tool_use_id, .. } => {
                        assert_eq!(open.as_deref(), Some(tool_use_id.as_str()));
                        open = None;
                    }
                    _ => {}
                }
            }
        }
        assert!(open.is_none());
        // First retained message starts a turn.
        assert_eq!(messages[0].role, MessageRole::User);
        // Small histories are untouched.
        let mut small = vec![ChatMessage::user("hi"), ChatMessage::assistant("hello")];
        assert!(!trim_cron_session_messages(&mut small));
        assert_eq!(small.len(), 2);
    }

    #[tokio::test]
    async fn run_errors_are_scrubbed_of_configured_secrets() {
        let service =
            CronService::with_options(":memory:", 4, vec!["super-secret-token".into()], true)
                .unwrap();
        service
            .start(Arc::new(|_, _| {
                Box::pin(async {
                    Err(WaseemError::Agent(
                        "upstream rejected key super-secret-token at /bot123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghi/run"
                            .into(),
                    ))
                })
            }))
            .await
            .unwrap();
        let job = service.wake("scrub").await.unwrap();
        let runs = wait_for_runs(&service, &job.id, 1, Duration::from_secs(5)).await;
        let last_error = service.get_job(&job.id).await.unwrap().last_error;
        service.stop().await;
        let error = runs[0].error.as_deref().unwrap();
        assert!(!error.contains("super-secret-token"), "{error}");
        assert!(error.contains("[redacted]"), "{error}");
        assert!(!error.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"), "{error}");
        assert!(!last_error.unwrap().contains("super-secret-token"));
    }
}
