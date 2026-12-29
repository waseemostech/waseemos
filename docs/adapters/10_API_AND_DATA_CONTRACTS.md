# 10. Proposed RPC and Persistence Contracts

> **Status:** `adapters.slots.list` is implemented as a read-only authenticated catalog endpoint. `adapters.packages.run` invokes one approved WASI Preview 1 package through the bounded one-shot host. Package trust/install/run CLI commands are implemented. Other `adapters.*`, `skills.rescan`, and `build.*` entries remain proposed design input. See `17_PHASE_3_SLOT_CATALOG_CONTRACT.md` and `19_PHASE_5_PACKAGE_STORE_CONTRACT.md` for implemented contracts.

The remaining proposals in this document are design contracts, not implemented endpoints. The current slot-list contract is already implemented over the existing gateway transport; persistence and mutable package lifecycle remain deferred until their owners are defined.

## 10.1 Wire envelope and common rules

Proposed success and error envelope:

```json
{"ok":true,"result":{}}
{"ok":false,"error":{"code":"PERMISSION_DENIED","message":"Adapter permission is not granted.","hints":["Request the named permission."]}}
```

- Transport authentication and per-method authorization are both required. Authentication alone is not permission to install, approve, grant, or call an adapter.
- Validate request size, IDs, versions, enum values, paths, timeouts, capability names and permission scopes before I/O.
- Every mutating or long-running request carries a request/correlation ID. Never put credential values or secret payloads in errors, status, audit details or build output.
- Unknown methods or unsupported capability names return `NOT_SUPPORTED`; unsupported major API versions fail closed.
- `adapters.call` validates the manifest capability and input schema before entering the host. A declared permission must be named on the call and covered by a non-expired, non-revoked grant for that exact adapter version.

Proposed stable error codes: `INVALID_MANIFEST`, `INCOMPATIBLE`, `MISSING_DEPENDENCY`, `NEEDS_CREDENTIALS`, `BUILD_FAILED`, `TEST_FAILED`, `SIGNATURE_INVALID`, `PERMISSION_DENIED`, `START_FAILED`, `UNHEALTHY`, `NOT_FOUND`, `CONFLICT`, `TIMEOUT`, `CANCELLED`, `TOOLCHAIN_MISSING`, `PATH_TRAVERSAL`, `SKILL_INVALID`, `ALREADY_EXISTS`, `NOT_ACTIVE`, `NOT_SUPPORTED`, and `INTERNAL`. Each error has a safe message and optional remediation hints.

## 10.2 Proposed RPC surface

| Method | Inputs | Result and behavior |
|---|---|---|
| `adapters.slots.list` | optional `source` and `id` strings | `{"schema_version":1,"slots":[...]}` with source refs and independently derived implementation, availability, configuration, enabled, connected and platform facts. Secret values and paths are excluded. |
| `adapters.packages.run` | `adapter_id`, exact `version`, granted `permission`, JSON `input` | JSON response from the signed exact-version WASI package. Requires gateway authentication and current trust/grant authorization. It is one-shot and does not mark a slot or connection active. |
| `adapters.list` | optional filters | List installed/runtime adapter summaries; installed does not imply active. |
| `adapters.inspect` | `adapter_id` | Detailed manifest/package/runtime/health/permission status; no secret values. |
| `adapters.validate` | manifest text or staging directory | Validity, identity, compatibility, policy revision, overall decision, risk score and per-permission decisions. Validation does not install or activate. |
| `adapters.install` | staging directory, optional approval record | Verify manifest, policy, package digests and approval; store immutable version. Does not activate. |
| `adapters.start` | adapter ID, exact version, optional slot ID | Validate package, signature, platform, credentials, permissions and grants; start, health-check, publish, then return active status. |
| `adapters.stop` | adapter ID, optional drain timeout | Remove new calls from dispatch first, then drain/stop; return whether work drained or was forced. |
| `adapters.detach` | adapter ID | Stop and detach from live dispatch while preserving package and metadata. |
| `adapters.upgrade` | adapter ID, candidate version, optional drain timeout | Verify/start/health-check candidate beside old version, switch atomically, then drain old version. Failure leaves old version serving. |
| `adapters.rollback` | adapter ID, optional drain timeout | Reactivate the previous known-good version through the same verification path. |
| `adapters.uninstall` | adapter ID and version | Remove a non-active immutable package; active version returns `CONFLICT`. Preserve audit history and user data. |
| `adapters.logs` | adapter ID, limit/cursor | Read redacted lifecycle/audit records, not raw secrets or arbitrary process output. |
| `adapters.health` | adapter ID | Return current health evidence or run a bounded probe. Health failure moves active state to unhealthy. |
| `adapters.call` | adapter ID, capability, optional named permission/input/timeout | Authorize exact version and scope, validate schema, enforce in-flight limit and deadline, return typed output/error. |
| `skills.list` | optional filters | List validated skill versions and active/deprecated state. |
| `skills.validate` | staged directory or text | Return validity, skill ID/version, digest and all validation issues. |
| `skills.register` | staging directory, optional actor/provenance | Validate and atomically register an immutable version. |
| `skills.reload` | skill ID | Revalidate/reload active version; on error retain the previous active version. |
| `skills.rescan` | none | Discover external skill versions, validate each and return newly registered records/issues. |
| `build.toolchain_info` | optional target list | Report actual Cargo/rustc/rustup and installed targets; unavailable binaries are explicit. |
| `build.create_project` | named template and workspace ID | Create a contained workspace; duplicate ID returns `ALREADY_EXISTS`. |
| `build.write_file` | workspace ID, relative path, content | Write only below that workspace and within configured byte limits. |
| `build.check` | workspace ID and optional target | Run allowlisted `cargo check`; return a real `BuildReport`. |
| `build.test` | workspace ID and optional target | Run allowlisted `cargo test`; return a real `BuildReport`. |
| `build.compile` | workspace ID, target/profile | Run allowlisted Cargo build and report actual artifacts/digests. |
| `build.report` | build ID | Return stored structured report with bounded/redacted output. |
| `audit.list` | optional limit/cursor/filter | Return redacted append-only audit events under operator authorization. |
| `core.recover` | none/operator-only | Replay lifecycle journal; report stale transitions and adapters that were active before restart. |
| `core.status` | none | Report platform, core version, adapter counts, slot states and skill counts from real stores. |

These names are a proposed v2 surface. Do not add all endpoints at once; define and implement them behind the phase gates in `06_IMPLEMENTATION_ROADMAP.md`.

## 10.3 State and response records

Slot state and adapter runtime state are distinct. The 14 proposed slot states are `registered_empty`, `installed_disabled`, `needs_credentials`, `needs_permission`, `missing_dependency`, `unsupported_platform`, `validating`, `ready`, `starting`, `active`, `unhealthy`, `stopping`, `stopped`, and `failed`. A slot may be empty while the adapter registry has no runtime record.

The proposed adapter runtime vocabulary is `DISCOVERED`, `VALIDATING`, `VALIDATED`, `PREPARING`, `STARTING`, `ACTIVE`, `DRAINING`, `STOPPED`, `INVALID_MANIFEST`, `INCOMPATIBLE`, `MISSING_DEPENDENCY`, `NEEDS_CREDENTIALS`, `SIGNATURE_INVALID`, `PERMISSION_DENIED`, `START_FAILED`, and `UNHEALTHY`. `BUILD_FAILED` and `TEST_FAILED` belong to build reports before install, not active runtime transitions.

Example status (values are illustrative):

```json
{
  "id": "example.calendar",
  "state": "ACTIVE",
  "active_version": "0.1.0",
  "previous_good_version": null,
  "last_version": "0.1.0",
  "platform": "windows-x86_64",
  "fingerprint_sha256": "<64 lowercase hex characters>",
  "signature_status": "valid",
  "granted_capabilities": ["calendar.read"],
  "grant_ids": ["<opaque grant id>"],
  "health": "healthy",
  "in_flight": 0,
  "last_error": null,
  "started_at": 1766726400
}
```

`active` means the worker started, passed health check and was published. `installed` does not mean active. `fingerprint_sha256` identifies bytes; it does not prove approval. `signature_status`, granted scopes and health are separate fields. Runtime state never contains secret material.

The slot record needs at minimum: schema/version, stable slot ID, display name, purpose, suggested kind, enabled/auto-start flags, default path, state, optional adapter ID/version binding, remediation, created/updated times. Opening the store adds missing defaults without overwriting user flags or bindings. Custom slot IDs must be validated and unique. Presence of a slot or directory never means installed, authenticated, connected or healthy.

## 10.4 Lifecycle and call invariants

- Start/stop are idempotent. Concurrent start requests for one adapter produce one running instance.
- Stop removes the live handle from dispatch before it waits for in-flight work. It returns only after drained or forced termination is reported.
- Health and call deadlines are bounded. Calls hold an in-flight guard; no global registry-map lock is held while host I/O awaits.
- Upgrade verifies and health-checks a candidate while the old version serves. Swap is short and atomic; rollback rechecks old package identity, signature, policy and grants.
- The journal is written before each externally visible transition. Recovery never silently restores `ACTIVE`; it reports previously active identities for re-verification/restart.
- A slot is not a package. A package is not a running process. A skill is not an adapter or permission.
- Missing optional credentials, toolchains or platforms produce explicit unavailable states and remediation; they do not fabricate success or block unrelated gateway startup.

## 10.5 Persistence model and ownership gate

These records are proposed logical entities, not a selected database schema. The current repository has JSON/JSON5 config, separate subsystem SQLite stores and file-backed sessions, but no shared adapter migration framework. Phase 5 must select the owner, transactional boundaries, schema migration, filesystem permissions, backup and retention behavior before implementation. Phase 4 trust and version-bound authorization must pass before any third-party package executes.

| Entity | Required information and invariants |
|---|---|
| `AdapterSlot` | Slot identity, suggested kind, user flags, optional exact package binding, state and remediation. Defaults never overwrite user state. |
| `AdapterPackage` | ID/version/platform/kind, manifest/tree/package/artifact digests, immutable path, exact capability/permission lists, approval record, test report digest and install time. Recompute digests when loading/activating. |
| `AdapterRuntime` | Active/previous-good/last versions, state, instance ID, health, last safe error, in-flight/started/stopped timestamps. Do not persist process handles as reusable runtime truth. |
| `PermissionGrant` | Opaque ID, adapter ID and exact version, capabilities/permissions, issue/expiry/revocation times, issuer and approval reference. Production grants must be durable or explicitly unavailable after restart. |
| `SkillRecord` | Skill ID/version/title/path/digest/state/creator/provenance/validation and registration times. Same ID/version with changed bytes is rejected. |
| `JournalEvent` | Monotonic sequence, timestamp, adapter, operation, from/to states, version and correlation ID. Append and sync before the action; corruption is a hard recovery error. |
| `AuditEvent` | Event ID, time, actor, action, subject, result, correlation ID and redacted details. Define retention and operator access. |
| `BuildReport` | Build/workspace IDs, allowlisted operation, result/exit/timeout/duration, bounded redacted output, artifact digest and canonical report digest. |

Spark v2 shows an illustrative filesystem layout (`slots.json`, `runtime.json`, append-only journal/audit, immutable package tree, skill index, build workspace) and a possible relational mapping (`adapter_slot`, `adapter_package`, `adapter_runtime`, `permission_grant`, `skill_record`, `journal_event`, `audit_event`). Neither layout is selected for WaseemOS. The export explicitly keeps grants in memory in its reference implementation and calls durable production grant storage a gap; WaseemOS must not inherit that gap.

## 10.6 Events and durability

Proposed events include adapter state change, adapter call failure, skill registration, build completion and grant issue/revocation. Event delivery is notification, not the source of truth; a reconnecting UI must refresh through list/status RPC. Events carry IDs and safe correlation data, never credentials or full sensitive inputs.

Atomic file replacement may suit small config/index files. Journal durability requires an append plus sync before action and strict replay. Audit durability/retention needs an explicit policy. If SQLite is chosen, specify transaction boundaries and synchronous/WAL settings. Grants must survive restart with expiry/revocation preserved, or activation must fail closed until the authoritative grant source is available.
