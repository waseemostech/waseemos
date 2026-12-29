# Phase 4 Readiness Audit: Trust Before Package Execution

**Status:** Phase 4 trust primitives and durable SQLite trust/grant storage are implemented in `crates/waseemos-adapters`; local operator CLI and Phase 5 Gateway one-shot grant enforcement are wired. Persistent package lifecycle and mutable slot bindings remain open.
**Decision:** Establish package identity, trust, authorization and durable ownership before any third-party adapter package can be installed or executed.

## 1. Why the original phase order was unsafe

The earlier roadmap put lifecycle journaling and executable package upgrades before package trust and authorization. That would make it possible to build an update path without a locally verified artifact identity, signature policy, version-bound permission model or approved execution boundary. A journal makes state transitions recoverable; it does not establish that the bytes are safe or authorized.

Therefore, the old Phase 4 sequence (journal, recovery, upgrades) is moved after trust and package/host ownership. This is an ordering correction, not a claim that the missing controls already exist.

## 2. Current source evidence

| Source owner | What the code actually owns | Phase 4 implication |
|---|---|---|
| `crates/waseemos-gateway/src/adapter_slots.rs` | Static catalog descriptors and source-derived channel/tool facts. No mutable slot binding or installed package record. | Keep the Phase 3 endpoint read-only. It cannot identify an upgrade target. |
| `crates/waseemos-channels/src/manager.rs` and `crates/waseemos-channels/src/lib.rs` | Typed channel registration and per-channel actor start/stop/send/status. | This is the current channel host. It does not load arbitrary package versions or expose a generic package switch. |
| `crates/waseemos-gateway/src/plugins.rs` | `PluginManager` installs data-only skill packs, validates skill files, records a simple name/version and optional Git source/ref/commit, and enables/disables/removes packs. Git update stages a tree and swaps directories. | This is not an executable adapter package manager. There is no adapter entrypoint, permission declaration, package digest/signature, process handle, adapter health check or restart journal. The in-flight operation attempts rollback on rename failure, but startup recovery for a process crash is absent. |
| `crates/waseemos-gateway/src/runtime.rs` | Run-scoped tool/skill assembly and file-backed session checkpoint persistence. | Session checkpoints cannot act as adapter package or lifecycle storage. |
| `crates/waseemos-gateway/src/cron_scheduler.rs` and `webhook_store.rs` | Separate subsystem-owned SQLite stores. | Do not add adapter records to either database without an explicit domain owner and migration contract. |
| `crates/waseemos-infra/src/exec_approvals.rs` | Host command/process approval. | These approvals do not bind a package digest, adapter version or call permission. |
| `crates/waseemos-gateway/src/protocol.rs`, `ws_handler.rs`, and `crates/waseemos-cli/src/main.rs` | Authenticated read-only slot listing, one-shot exact-package run RPC and local operator package/trust CLI. | Persistent binding, install/upgrade orchestration, start/stop, rollback and service-capability RPCs remain unimplemented. |

The source audit found no credential-handle broker or service-capability broker. The `waseemos-adapters` crate provides deterministic package identity, Ed25519 approval verification, SQLite trust-key/approval/grant storage, revocation, exact-version authorization, and a restricted one-shot WASI host. The Gateway now exposes authenticated `adapters.packages.run`, which rechecks the current grant and executes under bounded resources. This does not create a persistent adapter connection or grant WASI network/filesystem access. A content hash alone detects changed bytes; it does not prove approval or grant permission.

## 3. Phase ordering and gates

### Phase 4 — Trust, artifact identity and authorization

The code implements strict package manifest/directory validation, deterministic package digesting, Ed25519 approval verification, durable public-key/approval/grant storage, key and grant revocation, exact-version per-permission authorization, and a persistent monotonic policy revision. Advancing policy revision immediately invalidates grants from older signed approvals. The CLI is available as `waseemos adapters trust policy|keys|approvals|grants`. The Phase 5 Gateway one-shot host now invokes this authorization on every call. Protected trust-root/update and persistent lifecycle policy remain open. The current database relies on the operating-system account boundary and does not defend against same-user compromise.

Operator workflow:

```text
waseemos adapters trust keys add --public-key-hex <64-hex-bytes> --expected-key-id <independently-verified-fingerprint> --label <operator-label>
waseemos adapters trust keys list
waseemos adapters trust policy show
waseemos adapters trust policy advance <higher-revision>
waseemos adapters trust approvals import --package <package-directory> --file <signed-approval.json>
waseemos adapters trust grants list
waseemos adapters trust grants revoke <grant-id>
waseemos adapters trust keys revoke <key-id> --reason <reason>
```

The expected key fingerprint is mandatory on add so an operator can compare it with a separately trusted signer channel before persistence. This CLI cannot create or sign approvals; no private signing key is stored by WaseemOS.

**Evidence and remaining gate:** crate and host evidence covers strict package directories/paths/lists, digest changes, signature/package tampering, unknown/revoked keys, expiry, durable reopen, key/grant revocation, exact-version authorization, policy-revision invalidation/re-approval and the current Gateway one-shot call. Cross-platform canonical digest vectors, protected trust-root management and persistent lifecycle remain open. A successful hash comparison alone is not an approval.

### Phase 5 — Package store, slot binding and execution-host contract

An immutable digest-addressed package store and restricted one-shot WASI Preview 1 host are implemented; see `19_PHASE_5_PACKAGE_STORE_CONTRACT.md`. Mutable slot bindings, filesystem permission/retention/uninstall policy, full platform/API enforcement, host-call capabilities, and Gateway lifecycle integration remain open. The host revalidates trust/grants before each invocation. Keep ChannelManager as the owner of existing built-in channels.

**Gate:** exact package/version binding; immutable installed bytes; path/symlink escape rejection; supported platform/API checks; no host start on failed trust/grant checks; conformance tests for lifecycle and concurrent calls; an explicit decision between WASM, restricted child process or remote host.

### Phase 6 — Journal, recovery and verified upgrades

Only after Phases 4 and 5 pass, journal each durable transition before its externally visible action. Recovery must treat process handles as gone, revalidate package/trust/grants and never restore `ACTIVE` from stale persisted state alone. Stage and health-check a trusted candidate while the old version serves; switch dispatch briefly; drain the old version; verify rollback through the same trust and grant policy.

**Gate:** crash injection at each transition; truncated/corrupt journal behavior; interrupted install and swap recovery; tampered candidate rejection; failed start/health preserving old service; in-flight drain; rollback trust recheck; no false active status after restart.

### Later phases

The build worker and skill-registry work follow as separate scopes. The existing `PluginManager` remains the skill-pack owner; do not silently rename its data bundles into executable adapters. Build and signing credentials must remain outside the worker. Platform expansion follows only after host conformance evidence exists.

## 4. Explicit non-goals for this audit

- No mutable slot binding or lifecycle journal was added.
- No persistent adapter start/stop/rollback RPC or UI control was added. Web/TUI status pages are read-only; `adapters.packages.run` performs one bounded call and does not create a connection.
- The CLI can run approved WASI modules as one-shot calls, but this does not establish Gateway-managed connection availability.
- No claim is made that a skill-pack directory swap provides crash recovery for executable adapters.
- No live external account delivery was performed.

This audit is complete when the roadmap, threat model and implementation prompt agree on this order. Code phases remain open until their own source and verification gates pass.
