//! One-time execution approvals bound to an exact command, working directory
//! and expiry, with real wait/resolve notifications, broadcast events and an
//! append-only JSONL audit log.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::{mpsc, watch};
use waseemos_types::WaseemError;

/// Default lifetime of a pending approval in seconds.
pub const DEFAULT_APPROVAL_TTL_SECS: u32 = 120;
/// Maximum bytes of a command kept in the audit log.
const AUDIT_COMMAND_LIMIT: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Consumed,
    Expired,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecApproval {
    pub id: String,
    pub command: String,
    /// SHA-256 hex digest of `command` (stable identity for audit logs).
    #[serde(default)]
    pub command_hash: String,
    pub cwd: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Who requested the approval (`agent:<session>` or `operator:<connection>`).
    #[serde(default)]
    pub requested_by: String,
    /// Who resolved the approval, derived server-side (never from client JSON).
    #[serde(default)]
    pub resolved_by: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub resolved_at: Option<DateTime<Utc>>,
    pub status: ApprovalStatus,
}

/// Broadcast event forwarded to the gateway (`(event_name, payload)`).
pub type ApprovalEvent = (String, serde_json::Value);

#[derive(Default)]
struct Inner {
    requests: HashMap<String, ExecApproval>,
    waiters: HashMap<String, watch::Sender<ApprovalStatus>>,
}

pub struct ExecApprovals {
    inner: Mutex<Inner>,
    audit_path: Option<PathBuf>,
    events: Option<mpsc::UnboundedSender<ApprovalEvent>>,
}

impl Default for ExecApprovals {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            audit_path: None,
            events: None,
        }
    }
}

impl ExecApprovals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append approval lifecycle events to a JSONL audit file.
    pub fn with_audit_log(mut self, path: PathBuf) -> Self {
        self.audit_path = Some(path);
        self
    }

    /// Forward `exec.approval.requested` / `exec.approval.resolved` events to a
    /// broadcast sink (the gateway forwards them over WebSocket).
    pub fn with_events(mut self, tx: mpsc::UnboundedSender<ApprovalEvent>) -> Self {
        self.events = Some(tx);
        self
    }

    /// Audit log path when configured.
    pub fn audit_path(&self) -> Option<&std::path::Path> {
        self.audit_path.as_deref()
    }

    /// Request approval for a command in the process current directory.
    pub async fn request(
        &self,
        command: String,
        ttl_secs: u32,
    ) -> Result<ExecApproval, WaseemError> {
        let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
        self.request_in_directory(command, cwd, ttl_secs).await
    }

    /// Request approval created through the operator RPC.
    pub async fn request_in_directory(
        &self,
        command: String,
        cwd: String,
        ttl_secs: u32,
    ) -> Result<ExecApproval, WaseemError> {
        self.create(command, cwd, ttl_secs, None, "operator:rpc".to_string())
    }

    /// Request approval created through an authenticated operator connection;
    /// `requested_by` must be derived server-side from the connection identity.
    pub async fn request_in_directory_by(
        &self,
        command: String,
        cwd: String,
        ttl_secs: u32,
        requested_by: String,
    ) -> Result<ExecApproval, WaseemError> {
        self.create(command, cwd, ttl_secs, None, requested_by)
    }

    /// Request approval for an agent tool call awaiting a human decision.
    pub async fn request_for_agent(
        &self,
        command: String,
        cwd: String,
        session_id: String,
        ttl_secs: u32,
    ) -> Result<ExecApproval, WaseemError> {
        let requested_by = format!("agent:{session_id}");
        self.create(command, cwd, ttl_secs, Some(session_id), requested_by)
    }

    fn create(
        &self,
        command: String,
        cwd: String,
        ttl_secs: u32,
        session_id: Option<String>,
        requested_by: String,
    ) -> Result<ExecApproval, WaseemError> {
        if command.trim().is_empty() || !(1..=3600).contains(&ttl_secs) {
            return Err(WaseemError::Config(
                "Command and TTL from 1 to 3600 seconds are required".into(),
            ));
        }
        let now = Utc::now();
        let approval = ExecApproval {
            id: uuid::Uuid::new_v4().to_string(),
            command_hash: hash_command(&command),
            command,
            cwd,
            session_id,
            requested_by,
            resolved_by: None,
            reason: None,
            created_at: now,
            expires_at: now + chrono::Duration::seconds(ttl_secs.into()),
            resolved_at: None,
            status: ApprovalStatus::Pending,
        };
        let (tx, _rx) = watch::channel(ApprovalStatus::Pending);
        {
            let mut inner = self.lock();
            inner.requests.insert(approval.id.clone(), approval.clone());
            inner.waiters.insert(approval.id.clone(), tx);
        }
        self.record("requested", &approval, None);
        Ok(approval)
    }

    /// Subscribe to status changes for an approval. Returns `None` for unknown IDs.
    pub fn subscribe(&self, id: &str) -> Option<watch::Receiver<ApprovalStatus>> {
        let inner = self.lock();
        inner.waiters.get(id).map(|sender| sender.subscribe())
    }

    /// Look up an approval (applying lazy expiry).
    pub async fn get(&self, id: &str) -> Option<ExecApproval> {
        let expired = {
            let mut inner = self.lock();
            let approval = inner.requests.get_mut(id)?;
            let changed = expire(approval);
            let snapshot = approval.clone();
            (changed, snapshot)
        };
        if expired.0 {
            self.record("expired", &expired.1, None);
            self.notify(&expired.1);
        }
        Some(expired.1)
    }

    /// Resolve an approval as a generic operator.
    pub async fn resolve(&self, id: &str, allow: bool) -> Result<ExecApproval, WaseemError> {
        self.resolve_with_actor(id, allow, "operator:rpc", None)
            .await
    }

    /// Resolve a pending approval. `resolved_by` must be derived server-side
    /// (connection identity / role), never from untrusted client parameters.
    pub async fn resolve_with_actor(
        &self,
        id: &str,
        allow: bool,
        resolved_by: &str,
        reason: Option<String>,
    ) -> Result<ExecApproval, WaseemError> {
        let outcome = {
            let mut inner = self.lock();
            let approval = inner
                .requests
                .get_mut(id)
                .ok_or_else(|| WaseemError::Unauthorized("Unknown execution approval".into()))?;
            expire(approval);
            if approval.status != ApprovalStatus::Pending {
                return Err(WaseemError::Unauthorized(
                    "Approval is no longer pending".into(),
                ));
            }
            approval.status = if allow {
                ApprovalStatus::Approved
            } else {
                ApprovalStatus::Denied
            };
            approval.resolved_by = Some(resolved_by.to_string());
            approval.reason = reason;
            approval.resolved_at = Some(Utc::now());
            approval.clone()
        };
        self.record(
            "resolved",
            &outcome,
            Some(serde_json::json!({"allow": allow})),
        );
        self.notify(&outcome);
        Ok(outcome)
    }

    /// Consume an approved approval bound to the exact command and directory.
    pub async fn consume(&self, id: &str, command: &str) -> Result<(), WaseemError> {
        let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
        self.consume_in_directory(id, command, &cwd).await
    }

    pub async fn consume_in_directory(
        &self,
        id: &str,
        command: &str,
        cwd: &str,
    ) -> Result<(), WaseemError> {
        let invalid =
            || WaseemError::Unauthorized("Command does not have a valid execution approval".into());
        let outcome: Result<ExecApproval, (WaseemError, Option<ExecApproval>)> = {
            let mut inner = self.lock();
            let Some(approval) = inner.requests.get_mut(id) else {
                return Err(WaseemError::Unauthorized(
                    "Unknown execution approval".into(),
                ));
            };
            let just_expired = expire(approval);
            if just_expired {
                Err((invalid(), Some(approval.clone())))
            } else if approval.status != ApprovalStatus::Approved
                || approval.command != command
                || approval.cwd != cwd
            {
                Err((invalid(), None))
            } else {
                approval.status = ApprovalStatus::Consumed;
                approval.resolved_at = Some(Utc::now());
                Ok(approval.clone())
            }
        };
        match outcome {
            Ok(approval) => {
                self.record("consumed", &approval, None);
                self.notify(&approval);
                Ok(())
            }
            Err((error, expired)) => {
                if let Some(expired) = expired {
                    self.record("expired", &expired, None);
                    self.notify(&expired);
                }
                Err(error)
            }
        }
    }

    /// Cancel a still-pending approval (run cancelled/disconnected). Safe to
    /// call from `Drop`; later resolves return "no longer pending".
    pub fn cancel_pending(&self, id: &str, reason: &str) {
        let cancelled = {
            let mut inner = self.lock();
            let Some(approval) = inner.requests.get_mut(id) else {
                return;
            };
            if approval.status != ApprovalStatus::Pending {
                return;
            }
            approval.status = ApprovalStatus::Cancelled;
            approval.resolved_by = Some("system".into());
            approval.reason = Some(reason.to_string());
            approval.resolved_at = Some(Utc::now());
            approval.clone()
        };
        self.record("cancelled", &cancelled, None);
        self.notify(&cancelled);
    }

    /// Mark a pending approval expired after its TTL elapsed.
    pub fn expire_pending(&self, id: &str) {
        let expired = {
            let mut inner = self.lock();
            let Some(approval) = inner.requests.get_mut(id) else {
                return;
            };
            if approval.status != ApprovalStatus::Pending {
                return;
            }
            approval.status = ApprovalStatus::Expired;
            approval.resolved_at = Some(Utc::now());
            approval.clone()
        };
        self.record("expired", &expired, None);
        self.notify(&expired);
    }

    pub async fn list(&self) -> Vec<ExecApproval> {
        let (approvals, newly_expired) = {
            let mut inner = self.lock();
            let mut newly_expired = Vec::new();
            for approval in inner.requests.values_mut() {
                if expire(approval) {
                    newly_expired.push(approval.clone());
                }
            }
            let mut approvals: Vec<_> = inner.requests.values().cloned().collect();
            approvals.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            (approvals, newly_expired)
        };
        for approval in newly_expired {
            self.record("expired", &approval, None);
            self.notify(&approval);
        }
        approvals
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn notify(&self, approval: &ExecApproval) {
        let inner = self.lock();
        if let Some(sender) = inner.waiters.get(&approval.id) {
            let _ = sender.send(approval.status);
        }
    }

    fn emit(&self, event: &str, approval: &ExecApproval, detail: Option<serde_json::Value>) {
        let Some(tx) = &self.events else {
            return;
        };
        let payload = match event {
            "requested" => serde_json::json!({
                "approval_id": approval.id,
                "session_id": approval.session_id,
                "command": approval.command,
                "command_hash": approval.command_hash,
                "cwd": approval.cwd,
                "requested_by": approval.requested_by,
                "created_at": approval.created_at,
                "expires_at": approval.expires_at,
            }),
            _ => serde_json::json!({
                "approval_id": approval.id,
                "session_id": approval.session_id,
                "status": approval.status,
                "command_hash": approval.command_hash,
                "resolved_by": approval.resolved_by,
                "reason": approval.reason,
                "resolved_at": approval.resolved_at,
            }),
        };
        let event_name = if event == "requested" {
            "exec.approval.requested"
        } else {
            "exec.approval.resolved"
        };
        let payload = match detail {
            Some(extra) => {
                let mut base = payload;
                if let (Some(base_map), Some(extra_map)) = (base.as_object_mut(), extra.as_object())
                {
                    for (key, value) in extra_map {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
                base
            }
            None => payload,
        };
        let _ = tx.send((event_name.to_string(), payload));
    }

    /// Append one audit record (best-effort; failures are logged, never fatal).
    fn record(&self, event: &str, approval: &ExecApproval, detail: Option<serde_json::Value>) {
        let Some(path) = &self.audit_path else {
            self.emit(event, approval, detail);
            return;
        };
        let mut line = serde_json::json!({
            "ts": Utc::now().to_rfc3339(),
            "event": event,
            "approval_id": approval.id,
            "command_hash": approval.command_hash,
            "command": redact_command(&approval.command),
            "cwd": approval.cwd,
            "session_id": approval.session_id,
            "requested_by": approval.requested_by,
            "resolved_by": approval.resolved_by,
            "status": approval.status,
            "expires_at": approval.expires_at.to_rfc3339(),
            "reason": approval.reason,
        });
        if let (Some(map), Some(extra)) = (
            line.as_object_mut(),
            detail.as_ref().and_then(|d| d.as_object()),
        ) {
            for (key, value) in extra {
                map.insert(key.clone(), value.clone());
            }
        }
        let text = format!("{line}\n");
        let result = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| {
                use std::io::Write;
                file.write_all(text.as_bytes())
            });
        if let Err(error) = result {
            tracing::warn!(%error, path = %path.display(), "Failed to append approval audit record");
        }
        // Persist the lifecycle record before publishing the event. Subscribers
        // can immediately trigger a later transition (for example expiration),
        // so emitting first could reverse the append-only audit order.
        self.emit(event, approval, detail);
    }
}

/// Compute the SHA-256 hex digest of a command string.
pub fn hash_command(command: &str) -> String {
    format!("{:x}", Sha256::digest(command.as_bytes()))
}

/// Bound and scrub a command for audit logs: environment values of variables
/// whose names look secret-bearing are replaced with `[redacted]`.
fn redact_command(command: &str) -> String {
    let secrets: Vec<String> = std::env::vars()
        .filter(|(key, value)| {
            if value.len() < 8 {
                return false;
            }
            let key = key.to_ascii_uppercase();
            key.contains("KEY")
                || key.contains("TOKEN")
                || key.contains("SECRET")
                || key.contains("PASSWORD")
        })
        .map(|(_, value)| value)
        .collect();
    let scrubbed =
        waseemos_utils::secrets::scrub_secrets(command, secrets.iter().map(String::as_str));
    waseemos_utils::secrets::bound_body(&scrubbed, AUDIT_COMMAND_LIMIT).to_string()
}

fn expire(approval: &mut ExecApproval) -> bool {
    if approval.expires_at <= Utc::now() && approval.status == ApprovalStatus::Pending {
        approval.status = ApprovalStatus::Expired;
        approval.resolved_at = Some(Utc::now());
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approval_cannot_be_reused_or_changed() {
        let a = ExecApprovals::new();
        let request = a.request("echo approved".into(), 60).await.unwrap();
        assert!(a.consume(&request.id, "echo approved").await.is_err());
        a.resolve(&request.id, true).await.unwrap();
        assert!(a.consume(&request.id, "different").await.is_err());
        assert!(a
            .consume_in_directory(&request.id, "echo approved", "different-directory")
            .await
            .is_err());
        a.consume(&request.id, "echo approved").await.unwrap();
        assert!(a.consume(&request.id, "echo approved").await.is_err());
    }

    #[tokio::test]
    async fn approval_flow_emits_events_and_audit_records() {
        let dir = tempfile::tempdir().unwrap();
        let audit_path = dir.path().join("approvals-audit.jsonl");
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let approvals = ExecApprovals::new()
            .with_audit_log(audit_path.clone())
            .with_events(event_tx);
        let request = approvals
            .request_for_agent(
                "echo super-secret-env-value-123".into(),
                "/workspace".into(),
                "session-1".into(),
                60,
            )
            .await
            .unwrap();
        assert_eq!(request.status, ApprovalStatus::Pending);
        assert_eq!(request.requested_by, "agent:session-1");
        assert_eq!(
            request.command_hash,
            hash_command("echo super-secret-env-value-123")
        );
        let (event, payload) = event_rx.try_recv().expect("requested event");
        assert_eq!(event, "exec.approval.requested");
        assert_eq!(payload["approval_id"], request.id);
        assert_eq!(payload["session_id"], "session-1");
        assert_eq!(payload["command"], "echo super-secret-env-value-123");

        let rx = approvals.subscribe(&request.id).unwrap();
        assert_eq!(*rx.borrow(), ApprovalStatus::Pending);
        // Server-derived resolver identity wins; client-supplied values are not used.
        let resolved = approvals
            .resolve_with_actor(&request.id, true, "ws:conn-42", Some("looks safe".into()))
            .await
            .unwrap();
        assert_eq!(resolved.status, ApprovalStatus::Approved);
        assert_eq!(resolved.resolved_by.as_deref(), Some("ws:conn-42"));
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow(), ApprovalStatus::Approved);
        let (event, payload) = event_rx.try_recv().expect("resolved event");
        assert_eq!(event, "exec.approval.resolved");
        assert_eq!(payload["status"], "approved");
        assert_eq!(payload["resolved_by"], "ws:conn-42");

        approvals
            .consume_in_directory(&request.id, "echo super-secret-env-value-123", "/workspace")
            .await
            .unwrap();
        assert_eq!(
            approvals.get(&request.id).await.unwrap().status,
            ApprovalStatus::Consumed
        );
        // Replay is rejected without executing.
        assert!(approvals
            .consume_in_directory(&request.id, "echo super-secret-env-value-123", "/workspace")
            .await
            .is_err());

        let audit = std::fs::read_to_string(&audit_path).unwrap();
        let lines: Vec<serde_json::Value> = audit
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["event"], "requested");
        assert_eq!(lines[1]["event"], "resolved");
        assert_eq!(lines[1]["resolved_by"], "ws:conn-42");
        assert_eq!(lines[1]["allow"], true);
        assert_eq!(lines[2]["event"], "consumed");
        assert!(lines
            .iter()
            .all(|line| line["command_hash"] == request.command_hash.as_str()));
    }

    #[tokio::test]
    async fn audit_log_redacts_secret_environment_values() {
        std::env::set_var("WASEEMOS_TEST_AUDIT_API_KEY", "super-secret-env-value-123");
        let dir = tempfile::tempdir().unwrap();
        let audit_path = dir.path().join("approvals-audit.jsonl");
        let approvals = ExecApprovals::new().with_audit_log(audit_path.clone());
        let request = approvals
            .request_in_directory(
                "curl -H 'x: super-secret-env-value-123' https://example.invalid".into(),
                "/workspace".into(),
                60,
            )
            .await
            .unwrap();
        let audit = std::fs::read_to_string(&audit_path).unwrap();
        assert!(
            !audit.contains("super-secret-env-value-123"),
            "secret leaked: {audit}"
        );
        assert!(audit.contains("[redacted]"));
        assert!(audit.contains(&request.command_hash));
        assert!(audit.len() < 8_000);
    }

    #[tokio::test]
    async fn cancel_and_expiry_notify_waiters_and_reject_late_resolve() {
        let approvals = ExecApprovals::new();
        let request = approvals
            .request_for_agent("echo cancelled".into(), "/workspace".into(), "s".into(), 60)
            .await
            .unwrap();
        let rx = approvals.subscribe(&request.id).unwrap();
        approvals.cancel_pending(&request.id, "run interrupted");
        assert_eq!(*rx.borrow(), ApprovalStatus::Cancelled);
        let late = approvals
            .resolve_with_actor(&request.id, true, "ws:conn-1", None)
            .await
            .unwrap_err();
        assert!(late.to_string().contains("no longer pending"));
        assert!(approvals
            .consume_in_directory(&request.id, "echo cancelled", "/workspace")
            .await
            .is_err());

        let expiring = approvals
            .request_for_agent("echo expired".into(), "/workspace".into(), "s".into(), 1)
            .await
            .unwrap();
        let rx = approvals.subscribe(&expiring.id).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        approvals.expire_pending(&expiring.id);
        assert_eq!(*rx.borrow(), ApprovalStatus::Expired);
        assert!(approvals
            .resolve_with_actor(&expiring.id, true, "ws:conn-1", None)
            .await
            .is_err());
        assert!(approvals
            .consume_in_directory(&expiring.id, "echo expired", "/workspace")
            .await
            .is_err());
    }
}
