//! Real `/ws` integration tests for `cron.*` (`W-P1-09`): real gateway, real
//! SQLite `cron.db`, real `cron_runs` history, a loopback SSE provider fixture
//! and real session persistence. No mocked scheduler internals.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    net::SocketAddr,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, Semaphore},
    task::JoinHandle,
};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

/// Serializes tests in this binary because `WASEEMOS_SKIP_CRON` is a
/// process-wide environment variable read when a gateway state is built.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixture {
    calls: AtomicUsize,
    hold_remaining: Mutex<usize>,
    gate: Semaphore,
    fail: AtomicBool,
    started: mpsc::UnboundedSender<usize>,
}

impl Fixture {
    fn new(started: mpsc::UnboundedSender<usize>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            hold_remaining: Mutex::new(0),
            gate: Semaphore::new(0),
            fail: AtomicBool::new(false),
            started,
        }
    }
}

async fn completion(State(fixture): State<Arc<Fixture>>, Json(_request): Json<Value>) -> Response {
    let call = fixture.calls.fetch_add(1, Ordering::SeqCst);
    let _ = fixture.started.send(call);
    let hold = {
        let mut remaining = fixture.hold_remaining.lock().unwrap();
        if *remaining > 0 {
            *remaining -= 1;
            true
        } else {
            false
        }
    };
    if hold {
        let _ = fixture.gate.acquire().await;
    }
    if fixture.fail.load(Ordering::SeqCst) {
        // Deliberately echoes the configured provider credential so the cron
        // run-error scrubber is exercised for real.
        return Response::builder()
            .status(500)
            .body(Body::from(
                "upstream failure: rejected key sk-cron-secret-token",
            ))
            .unwrap();
    }
    let body = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"reply-{call}\"}},\"finish_reason\":\"stop\"}}]}}\r\n\r\ndata: [DONE]\r\n\r\n"
    );
    let chunks = body
        .bytes()
        .map(|byte| Ok::<_, Infallible>(vec![byte]))
        .collect::<Vec<_>>();
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}

async fn start_provider() -> (
    SocketAddr,
    Arc<Fixture>,
    mpsc::UnboundedReceiver<usize>,
    JoinHandle<()>,
) {
    let (started_tx, started_rx) = mpsc::unbounded_channel();
    let fixture = Arc::new(Fixture::new(started_tx));
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = upstream.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(fixture.clone());
    let task = tokio::spawn(async move {
        axum::serve(upstream, app).await.unwrap();
    });
    (address, fixture, started_rx, task)
}

fn base_config(dir: &Path, provider: SocketAddr) -> WaseemosConfig {
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = WaseemosConfig::default();
    // Config validation rejects port 0, so reserve a real free loopback port
    // the same way the other gateway integration tests do.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    config.gateway.port = listener.local_addr().unwrap().port();
    drop(listener);
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("cron-secret".into());
    config.agent.model = "openai/cron-fixture".into();
    config.agents.defaults.workspace = workspace.to_string_lossy().into();
    config.agents.defaults.max_concurrent_jobs = 4;
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("sk-cron-secret-token".into()),
            base_url: Some(format!("http://{provider}/v1")),
            ..Default::default()
        },
    );
    config
}

async fn spawn_gateway(dir: &Path, config: WaseemosConfig) -> (GatewayService, GatewayClient) {
    let config_path = dir.join("config.json");
    waseemos_config::io::save_config(&config_path, &config).unwrap();
    let service = GatewayService::start(config, config_path, dir.join("data"))
        .await
        .unwrap();
    let client = GatewayClient::new(&format!("ws://{}/ws", service.address))
        .with_auth(Some("cron-secret".into()), None);
    (service, client)
}

fn job_rows(dir: &Path) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("data/cron.db")).unwrap();
    conn.query_row("SELECT COUNT(*) FROM cron_jobs", [], |row| row.get(0))
        .unwrap()
}

fn run_rows(dir: &Path) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("data/cron.db")).unwrap();
    conn.query_row("SELECT COUNT(*) FROM cron_runs", [], |row| row.get(0))
        .unwrap()
}

async fn create_job(client: &GatewayClient, name: &str, schedule: &str, prompt: &str) -> Value {
    client
        .request(
            "cron.create",
            json!({"name": name, "schedule": schedule, "prompt": prompt, "model": "openai/cron-fixture"}),
        )
        .await
        .unwrap()
}

async fn runs(client: &GatewayClient, job_id: &str) -> Vec<Value> {
    client
        .request("cron.runs", json!({"job_id": job_id, "limit": 50}))
        .await
        .unwrap()["runs"]
        .as_array()
        .unwrap()
        .clone()
}

/// Wait until `count` runs exist and the newest `count` are all finished.
async fn wait_runs(
    client: &GatewayClient,
    job_id: &str,
    count: usize,
    timeout: Duration,
) -> Vec<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let current = runs(client, job_id).await;
        if current.len() >= count
            && current
                .iter()
                .take(count)
                .all(|run| run["status"] != "running")
        {
            return current;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {count} finished runs; last: {current:?}");
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn job(client: &GatewayClient, job_id: &str) -> Value {
    client
        .request("cron.list", json!({}))
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == job_id)
        .cloned()
        .unwrap_or_else(|| panic!("job {job_id} missing from cron.list"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_validation_and_delete_truth() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);
    let (mut service, client) = spawn_gateway(dir.path(), config).await;

    // Invalid schedule: rejected and never written to cron.db.
    let error = client
        .request(
            "cron.create",
            json!({"name": "bad", "schedule": "not a cron expression", "prompt": "p"}),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Invalid cron schedule"),
        "{error}"
    );
    assert_eq!(job_rows(dir.path()), 0);

    // A schedule that never occurs again is rejected.
    let error = client
        .request(
            "cron.create",
            json!({"name": "feb30", "schedule": "0 0 30 2 *", "prompt": "p"}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("never occurs"), "{error}");
    assert_eq!(job_rows(dir.path()), 0);

    // Malformed channel syntax and unknown channels are rejected at create.
    for (channel, needle) in [
        ("telegram", "channel:target"),
        ("not-a-channel:x", "Unknown channel"),
        ("telegram:42", "not registered"),
    ] {
        let error = client
            .request(
                "cron.create",
                json!({"name": "chan", "schedule": "0 0 1 1 *", "prompt": "p", "channel": channel}),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains(needle), "{channel}: {error}");
    }
    assert_eq!(job_rows(dir.path()), 0);

    // Model must be provider/model or a configured alias.
    let error = client
        .request(
            "cron.create",
            json!({"name": "model", "schedule": "0 0 1 1 *", "prompt": "p", "model": "gpt-4o"}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("provider/model"), "{error}");

    // Event triggers are explicitly unsupported.
    let error = client
        .request(
            "cron.create",
            json!({"name": "evt", "schedule": "0 0 1 1 *", "prompt": "p", "trigger": "Event"}),
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Event triggers are not supported"),
        "{error}"
    );
    assert_eq!(
        fixture.calls.load(Ordering::SeqCst),
        0,
        "no model call on rejected creates"
    );

    // Valid create persists to SQLite and returns the job.
    let created = create_job(&client, "valid", "0 0 1 1 *", "hello").await;
    let job_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["enabled"], true);
    assert_eq!(created["trigger"], "Recurring");
    assert_eq!(created["run_count"], 0);
    assert_eq!(created["skipped_count"], 0);
    assert!(created["next_run"].is_string());
    assert_eq!(job_rows(dir.path()), 1);
    assert_eq!(runs(&client, &job_id).await.len(), 0);

    // Delete truth: nonexistent -> false, real -> true, second delete -> false.
    let missing = client
        .request("cron.delete", json!({"job_id": "does-not-exist"}))
        .await
        .unwrap();
    assert_eq!(missing["deleted"], false);
    let deleted = client
        .request("cron.delete", json!({"job_id": job_id}))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    let again = client
        .request("cron.delete", json!({"job_id": job_id}))
        .await
        .unwrap();
    assert_eq!(again["deleted"], false);
    assert_eq!(job_rows(dir.path()), 0);

    // Unknown job id errors are explicit.
    let error = client
        .request("cron.run", json!({"job_id": "ghost"}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Unknown cron job"), "{error}");
    let error = client
        .request("cron.runs", json!({"job_id": "ghost"}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Job not found"), "{error}");

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_semantics_trigger_and_null_clearing() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, _fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);
    let (mut service, client) = spawn_gateway(dir.path(), config.clone()).await;

    let created = create_job(&client, "update-me", "0 0 1 1 *", "prompt v1").await;
    let job_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["model"], "openai/cron-fixture");

    // Omitted keys leave model/channel unchanged.
    let updated = client
        .request("cron.update", json!({"job_id": job_id, "name": "renamed"}))
        .await
        .unwrap();
    assert_eq!(updated["name"], "renamed");
    assert_eq!(updated["model"], "openai/cron-fixture");
    assert!(updated["channel"].is_null());

    // Explicit null clears model.
    let updated = client
        .request("cron.update", json!({"job_id": job_id, "model": null}))
        .await
        .unwrap();
    assert!(updated["model"].is_null());
    assert_eq!(job(&client, &job_id).await["model"], Value::Null);

    // Explicit string sets model again; alias / invalid values are validated.
    let updated = client
        .request(
            "cron.update",
            json!({"job_id": job_id, "model": "openai/cron-fixture"}),
        )
        .await
        .unwrap();
    assert_eq!(updated["model"], "openai/cron-fixture");
    let error = client
        .request(
            "cron.update",
            json!({"job_id": job_id, "model": "no-slash"}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("provider/model"), "{error}");

    // Trigger update works; Event is rejected.
    let updated = client
        .request(
            "cron.update",
            json!({"job_id": job_id, "trigger": "OneShot"}),
        )
        .await
        .unwrap();
    assert_eq!(updated["trigger"], "OneShot");
    let updated = client
        .request(
            "cron.update",
            json!({"job_id": job_id, "trigger": "Recurring"}),
        )
        .await
        .unwrap();
    assert_eq!(updated["trigger"], "Recurring");
    let error = client
        .request("cron.update", json!({"job_id": job_id, "trigger": "Event"}))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Event triggers are not supported"),
        "{error}"
    );

    // Channel validation on update: syntax, unknown name, unregistered adapter.
    for (channel, needle) in [
        ("telegram", "channel:target"),
        ("bogus:1", "Unknown channel"),
        ("telegram:42", "not registered"),
    ] {
        let error = client
            .request("cron.update", json!({"job_id": job_id, "channel": channel}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains(needle), "{channel}: {error}");
    }

    // Disabling clears next_run; re-enabling recomputes it from now.
    let disabled = client
        .request("cron.update", json!({"job_id": job_id, "enabled": false}))
        .await
        .unwrap();
    assert_eq!(disabled["enabled"], false);
    assert!(disabled["next_run"].is_null());
    let enabled = client
        .request("cron.update", json!({"job_id": job_id, "enabled": true}))
        .await
        .unwrap();
    assert_eq!(enabled["enabled"], true);
    let next_run = enabled["next_run"]
        .as_str()
        .unwrap()
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();
    assert!(
        next_run > chrono::Utc::now(),
        "re-enabling must schedule in the future"
    );

    // Invalid schedule on update is rejected and leaves the stored job intact.
    let error = client
        .request(
            "cron.update",
            json!({"job_id": job_id, "schedule": "garbage"}),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Invalid cron schedule"),
        "{error}"
    );
    assert_eq!(job(&client, &job_id).await["schedule"], "0 0 1 1 *");

    service.stop().await.unwrap();

    // Seed a persisted channel directly in cron.db (no network adapter needed),
    // restart, then prove omitted channel stays and explicit null clears it.
    {
        let conn = rusqlite::Connection::open(dir.path().join("data/cron.db")).unwrap();
        conn.execute(
            "UPDATE cron_jobs SET channel = 'discord:99' WHERE id = ?1",
            [&job_id],
        )
        .unwrap();
    }
    let (mut service, client) = spawn_gateway(dir.path(), config).await;
    assert_eq!(job(&client, &job_id).await["channel"], "discord:99");
    let updated = client
        .request(
            "cron.update",
            json!({"job_id": job_id, "prompt": "prompt v2"}),
        )
        .await
        .unwrap();
    assert_eq!(
        updated["channel"], "discord:99",
        "omitted channel must stay"
    );
    let updated = client
        .request("cron.update", json!({"job_id": job_id, "channel": null}))
        .await
        .unwrap();
    assert!(updated["channel"].is_null());
    assert_eq!(job(&client, &job_id).await["channel"], Value::Null);
    let stored_channel: Option<String> = {
        let conn = rusqlite::Connection::open(dir.path().join("data/cron.db")).unwrap();
        conn.query_row(
            "SELECT channel FROM cron_jobs WHERE id = ?1",
            [&job_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert!(
        stored_channel.is_none(),
        "explicit null must clear channel in cron.db"
    );

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_records_success_error_secret_free_and_session_persisted() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);
    let (mut service, client) = spawn_gateway(dir.path(), config).await;

    let created = create_job(&client, "runner", "0 0 1 1 *", "say hello").await;
    let job_id = created["id"].as_str().unwrap().to_string();
    let session_id = format!("cron:{job_id}");

    // Manual run returns a minted run_id and persists a success record.
    let queued = client
        .request("cron.run", json!({"job_id": job_id}))
        .await
        .unwrap();
    assert_eq!(queued["queued"], true);
    assert_eq!(queued["job_id"], job_id);
    let run_id = queued["run_id"].as_str().unwrap().to_string();
    assert!(uuid::Uuid::parse_str(&run_id).is_ok());
    let finished = wait_runs(&client, &job_id, 1, Duration::from_secs(15)).await;
    let run = &finished[0];
    assert_eq!(run["run_id"], run_id);
    assert_eq!(run["status"], "success");
    assert_eq!(run["trigger"], "manual");
    assert_eq!(run["session_id"], session_id);
    assert!(run["error"].is_null());
    let started_at = run["started_at"].as_str().unwrap();
    let finished_at = run["finished_at"].as_str().unwrap();
    assert!(
        finished_at >= started_at,
        "finished_at must be >= started_at"
    );
    assert!(run["duration_ms"].as_u64().is_some());
    assert_eq!(run_rows(dir.path()), 1);

    // Session history is persisted for `cron:<job_id>` with the real reply.
    let history = client
        .request("sessions.history", json!({"session_id": session_id}))
        .await
        .unwrap();
    let messages = history.as_array().unwrap();
    assert!(messages.len() >= 2, "{messages:?}");
    assert_eq!(messages[0]["role"], "user");
    let text = serde_json::to_string(messages).unwrap();
    assert!(text.contains("say hello"), "{text}");
    assert!(text.contains("reply-0"), "{text}");
    let sessions = client.request("sessions.list", json!({})).await.unwrap();
    assert!(
        sessions
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == &session_id),
        "{sessions:?}"
    );
    let current = job(&client, &job_id).await;
    assert_eq!(current["run_count"], 1);
    assert!(current["last_run"].is_string());
    assert!(current["last_error"].is_null());

    // Failing provider: run record status error, secret-free error, last_error set.
    fixture.fail.store(true, Ordering::SeqCst);
    let queued = client
        .request("cron.run", json!({"job_id": job_id}))
        .await
        .unwrap();
    let failed_run_id = queued["run_id"].as_str().unwrap().to_string();
    let finished = wait_runs(&client, &job_id, 2, Duration::from_secs(15)).await;
    let failed = finished
        .iter()
        .find(|run| run["run_id"] == failed_run_id)
        .expect("failed run recorded");
    assert_eq!(failed["status"], "error");
    let error_text = failed["error"].as_str().unwrap();
    assert!(!error_text.is_empty());
    assert!(
        !error_text.contains("sk-cron-secret-token"),
        "provider credential leaked into run error: {error_text}"
    );
    assert!(error_text.contains("[redacted]"), "{error_text}");
    let current = job(&client, &job_id).await;
    assert_eq!(current["run_count"], 2);
    let last_error = current["last_error"].as_str().unwrap();
    assert!(!last_error.contains("sk-cron-secret-token"), "{last_error}");
    assert!(last_error.contains("[redacted]"), "{last_error}");

    // Limit validation on cron.runs.
    let error = client
        .request("cron.runs", json!({"job_id": job_id, "limit": 0}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("limit"), "{error}");

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_job_does_not_block_rpcs_and_same_job_overlap_is_skipped() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, fixture, mut started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);
    let (mut service, client) = spawn_gateway(dir.path(), config).await;

    let slow = create_job(&client, "slow", "0 0 1 1 *", "slow job").await;
    let slow_id = slow["id"].as_str().unwrap().to_string();
    let quick = create_job(&client, "quick", "0 0 1 1 *", "quick job").await;
    let quick_id = quick["id"].as_str().unwrap().to_string();

    // Hold the next provider call (job A) at a barrier.
    *fixture.hold_remaining.lock().unwrap() = 1;
    let first_run = client
        .request("cron.run", json!({"job_id": slow_id}))
        .await
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    tokio::time::timeout(Duration::from_secs(10), started.recv())
        .await
        .unwrap()
        .expect("provider call for job A started");

    // While A is blocked, cron.list / cron.create / cron.run(B) stay fast.
    let list_started = Instant::now();
    let listed = client.request("cron.list", json!({})).await.unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(
        list_started.elapsed() < Duration::from_secs(2),
        "cron.list blocked behind a running job"
    );
    let create_started = Instant::now();
    let extra = create_job(&client, "created-while-busy", "0 0 1 1 *", "extra").await;
    assert!(extra["id"].is_string());
    assert!(
        create_started.elapsed() < Duration::from_secs(2),
        "cron.create blocked behind a running job"
    );
    let run_started = Instant::now();
    let quick_run = client
        .request("cron.run", json!({"job_id": quick_id}))
        .await
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        run_started.elapsed() < Duration::from_secs(2),
        "cron.run blocked behind a running job"
    );

    // Same-job overlap while A is active is skipped and recorded.
    let overlap_run = client
        .request("cron.run", json!({"job_id": slow_id}))
        .await
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    let skipped = loop {
        let current = runs(&client, &slow_id).await;
        if let Some(row) = current.iter().find(|run| run["run_id"] == overlap_run) {
            break row.clone();
        }
        assert!(
            Instant::now() < deadline,
            "skipped run was not recorded: {current:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    assert_eq!(skipped["status"], "skipped");
    assert_eq!(skipped["error"], "previous run still running");

    // Job B finishes while A is still held at the barrier.
    let quick_finished = wait_runs(&client, &quick_id, 1, Duration::from_secs(10)).await;
    assert_eq!(quick_finished[0]["run_id"], quick_run);
    assert_eq!(quick_finished[0]["status"], "success");

    // Release A; it completes successfully and its overlap skip is counted.
    fixture.gate.add_permits(1);
    let slow_finished = wait_runs(&client, &slow_id, 2, Duration::from_secs(15)).await;
    let first = slow_finished
        .iter()
        .find(|run| run["run_id"] == first_run)
        .expect("first run present");
    assert_eq!(first["status"], "success");
    let slow_job = job(&client, &slow_id).await;
    assert_eq!(
        slow_job["run_count"], 1,
        "skipped overlap must not count as a run"
    );
    assert_eq!(slow_job["skipped_count"], 1);

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_shot_fires_once_then_disables() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, _fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);
    let (mut service, client) = spawn_gateway(dir.path(), config).await;

    let created = client
        .request(
            "cron.create",
            json!({
                "name": "once",
                "schedule": "* * * * * *",
                "prompt": "fire once",
                "trigger": "OneShot",
                "model": "openai/cron-fixture"
            }),
        )
        .await
        .unwrap();
    let job_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["trigger"], "OneShot");

    let finished = wait_runs(&client, &job_id, 1, Duration::from_secs(15)).await;
    assert_eq!(finished[0]["status"], "success");
    assert_eq!(finished[0]["trigger"], "schedule");
    let current = job(&client, &job_id).await;
    assert_eq!(
        current["enabled"], false,
        "one-shot must disable after firing"
    );
    assert!(current["next_run"].is_null());
    assert_eq!(current["run_count"], 1);

    // It must not fire again on later ticks.
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert_eq!(runs(&client, &job_id).await.len(), 1);
    assert_eq!(job(&client, &job_id).await["run_count"], 1);

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupted_schedule_row_does_not_block_startup_and_healthy_jobs_fire() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, _fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);

    let (mut service, client) = spawn_gateway(dir.path(), config.clone()).await;
    let healthy = client
        .request(
            "cron.create",
            json!({"name": "healthy", "schedule": "* * * * * *", "prompt": "tick", "model": "openai/cron-fixture"}),
        )
        .await
        .unwrap();
    let healthy_id = healthy["id"].as_str().unwrap().to_string();
    let broken = create_job(&client, "broken", "0 0 1 1 *", "never").await;
    let broken_id = broken["id"].as_str().unwrap().to_string();
    service.stop().await.unwrap();

    // Corrupt one persisted schedule directly in SQLite before the next start.
    {
        let conn = rusqlite::Connection::open(dir.path().join("data/cron.db")).unwrap();
        conn.execute(
            "UPDATE cron_jobs SET schedule = 'not a cron expression' WHERE id = ?1",
            [&broken_id],
        )
        .unwrap();
    }

    // Gateway starts normally despite the corrupt row.
    let (mut service, client) = spawn_gateway(dir.path(), config).await;
    let listed = client.request("cron.list", json!({})).await.unwrap();
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let broken_row = rows.iter().find(|row| row["id"] == broken_id).unwrap();
    assert_eq!(broken_row["enabled"], false);
    assert!(broken_row["next_run"].is_null());
    assert!(
        broken_row["last_error"]
            .as_str()
            .unwrap()
            .contains("Invalid persisted schedule"),
        "{broken_row}"
    );
    let healthy_row = rows.iter().find(|row| row["id"] == healthy_id).unwrap();
    assert_eq!(healthy_row["enabled"], true);

    // Healthy job still fires automatically; the corrupt one never runs.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let healthy_runs = runs(&client, &healthy_id).await;
        if healthy_runs
            .first()
            .is_some_and(|run| run["status"] == "success")
        {
            assert_eq!(healthy_runs[0]["trigger"], "schedule");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "healthy job did not fire: {healthy_runs:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(runs(&client, &broken_id).await.is_empty());
    assert_eq!(job(&client, &broken_id).await["run_count"], 0);

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_cron_env_lists_persisted_jobs_and_refuses_execution() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);

    let (mut service, client) = spawn_gateway(dir.path(), config.clone()).await;
    let existing = create_job(&client, "existing", "0 0 1 1 *", "existing prompt").await;
    let existing_id = existing["id"].as_str().unwrap().to_string();
    service.stop().await.unwrap();

    struct EnvGuard;
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            std::env::remove_var("WASEEMOS_SKIP_CRON");
        }
    }
    std::env::set_var("WASEEMOS_SKIP_CRON", "1");
    let _guard = EnvGuard;

    let (mut service, client) = spawn_gateway(dir.path(), config).await;
    // cron.list shows the real persisted job even though execution is disabled.
    let listed = client.request("cron.list", json!({})).await.unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], existing_id);
    assert_eq!(listed[0]["enabled"], true);
    // cron.runs is read-only and still works.
    assert_eq!(runs(&client, &existing_id).await.len(), 0);
    // cron.run fails with the explicit disabled error (never a closed-channel error).
    let error = client
        .request("cron.run", json!({"job_id": existing_id}))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1"),
        "{error}"
    );
    // Creating an enabled job is refused; creating a disabled job is allowed.
    let error = client
        .request(
            "cron.create",
            json!({"name": "enabled", "schedule": "0 0 1 1 *", "prompt": "p"}),
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1"),
        "{error}"
    );
    let disabled = client
        .request(
            "cron.create",
            json!({"name": "disabled", "schedule": "0 0 1 1 *", "prompt": "p", "enabled": false}),
        )
        .await
        .unwrap();
    assert_eq!(disabled["enabled"], false);
    assert!(disabled["next_run"].is_null());
    // Updating while leaving a job enabled is refused; disabling is allowed.
    let error = client
        .request(
            "cron.update",
            json!({"job_id": existing_id, "prompt": "changed"}),
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1"),
        "{error}"
    );
    let disabled_existing = client
        .request(
            "cron.update",
            json!({"job_id": existing_id, "enabled": false}),
        )
        .await
        .unwrap();
    assert_eq!(disabled_existing["enabled"], false);
    // Deleting works and reports truth.
    let deleted = client
        .request("cron.delete", json!({"job_id": existing_id}))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    let again = client
        .request("cron.delete", json!({"job_id": existing_id}))
        .await
        .unwrap();
    assert_eq!(again["deleted"], false);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);

    service.stop().await.unwrap();
    drop(_guard);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_persists_state_and_stop_cancels_running_job_with_saved_session() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, fixture, mut started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);

    // First gateway: one successful manual run, then stop.
    let (mut service, client) = spawn_gateway(dir.path(), config.clone()).await;
    let created = create_job(&client, "persisted", "0 0 1 1 *", "persist me").await;
    let job_id = created["id"].as_str().unwrap().to_string();
    let first_run = client
        .request("cron.run", json!({"job_id": job_id}))
        .await
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    wait_runs(&client, &job_id, 1, Duration::from_secs(15)).await;
    let before = job(&client, &job_id).await;
    let before_next = before["next_run"].clone();
    let before_last_run = before["last_run"].clone();
    service.stop().await.unwrap();

    // Second gateway on the same data dir: jobs, run history, counters survive.
    let (mut service, client) = spawn_gateway(dir.path(), config.clone()).await;
    let after = job(&client, &job_id).await;
    assert_eq!(after["run_count"], 1);
    assert_eq!(after["last_run"], before_last_run);
    assert_eq!(after["next_run"], before_next);
    assert!(after["last_error"].is_null());
    let history = runs(&client, &job_id).await;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["run_id"], first_run);
    assert_eq!(history[0]["status"], "success");

    // Start a held job, then stop the gateway while it is running.
    let slow = create_job(&client, "slow-cancel", "0 0 1 1 *", "slow to cancel").await;
    let slow_id = slow["id"].as_str().unwrap().to_string();
    // Drain stale provider-start notifications from earlier runs so the wait
    // below synchronizes on THIS job's HTTP request, not a previous one.
    while started.try_recv().is_ok() {}
    *fixture.hold_remaining.lock().unwrap() = 1;
    let cancelled_run = client
        .request("cron.run", json!({"job_id": slow_id}))
        .await
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    tokio::time::timeout(Duration::from_secs(10), started.recv())
        .await
        .unwrap()
        .expect("slow job reached the provider");
    service.stop().await.unwrap();

    // Run record was finalized as cancelled, not left running.
    let stored_status: String = {
        let conn = rusqlite::Connection::open(dir.path().join("data/cron.db")).unwrap();
        conn.query_row(
            "SELECT status FROM cron_runs WHERE run_id = ?1",
            [&cancelled_run],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(stored_status, "cancelled");

    // Third gateway: the cancelled job's session was saved with consistent state.
    let (mut service, client) = spawn_gateway(dir.path(), config).await;
    let session_id = format!("cron:{slow_id}");
    let messages = client
        .request("sessions.history", json!({"session_id": session_id}))
        .await
        .unwrap();
    let messages = messages.as_array().unwrap();
    assert!(
        !messages.is_empty(),
        "cancelled cron run must persist its partial session"
    );
    assert_eq!(messages[0]["role"], "user");
    let text = serde_json::to_string(messages).unwrap();
    assert!(text.contains("slow to cancel"), "{text}");
    // No orphaned tool_use blocks without a matching tool_result.
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        for block in message["content"].as_array().unwrap() {
            match block["type"].as_str() {
                Some("tool_use") => open.push(block["id"].as_str().unwrap().to_string()),
                Some("tool_result") => {
                    let id = block["tool_use_id"].as_str().unwrap().to_string();
                    let index = open.iter().position(|open_id| *open_id == id);
                    assert!(
                        index.is_some(),
                        "tool_result without matching tool_use: {text}"
                    );
                    open.remove(index.unwrap());
                }
                _ => {}
            }
        }
    }
    assert!(open.is_empty(), "orphaned tool_use blocks: {open:?}");
    let slow_job = job(&client, &slow_id).await;
    assert_eq!(slow_job["run_count"], 1);
    let slow_runs = runs(&client, &slow_id).await;
    assert_eq!(slow_runs[0]["status"], "cancelled");

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cron_session_history_is_bounded_whole_turns() {
    let _env = ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (provider, _fixture, _started, provider_task) = start_provider().await;
    let config = base_config(dir.path(), provider);
    let (mut service, client) = spawn_gateway(dir.path(), config).await;

    let created = create_job(&client, "chatty", "0 0 1 1 *", "ping").await;
    let job_id = created["id"].as_str().unwrap().to_string();
    let session_id = format!("cron:{job_id}");
    // 42 runs x 2 messages = 84 messages > 80-message window.
    for index in 1..=42 {
        client
            .request("cron.run", json!({"job_id": job_id}))
            .await
            .unwrap();
        wait_runs(&client, &job_id, index, Duration::from_secs(15)).await;
    }
    let history = client
        .request("sessions.history", json!({"session_id": session_id}))
        .await
        .unwrap();
    // Every run was requested only after the previous one reported finished,
    // so all 42 must be real runs: none may be recorded as an overlap skip.
    let all_runs = runs(&client, &job_id).await;
    let skipped: Vec<&Value> = all_runs
        .iter()
        .filter(|run| run["status"] != "success")
        .collect();
    assert!(
        skipped.is_empty(),
        "{} of {} requested runs did not succeed: {:?}",
        skipped.len(),
        all_runs.len(),
        skipped
            .iter()
            .map(|run| (run["status"].clone(), run["error"].clone()))
            .collect::<Vec<_>>()
    );
    let messages = history.as_array().unwrap();
    assert!(
        messages.len() <= 80,
        "cron session grew past the 80-message window: {}",
        messages.len()
    );
    assert!(
        messages.len() >= 78,
        "window trimmed too aggressively: {}",
        messages.len()
    );
    assert_eq!(
        messages[0]["role"], "user",
        "history must start on a turn boundary"
    );
    assert_eq!(messages.last().unwrap()["role"], "assistant");
    // The session file on disk is equally bounded.
    let sessions_dir = dir.path().join("data/sessions");
    let mut largest = 0u64;
    for entry in std::fs::read_dir(&sessions_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            largest = largest.max(std::fs::metadata(&path).unwrap().len());
        }
    }
    assert!(
        largest > 0 && largest < 512 * 1024,
        "session file size {largest}"
    );

    service.stop().await.unwrap();
    provider_task.abort();
}
