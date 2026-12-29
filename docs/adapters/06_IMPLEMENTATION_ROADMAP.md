# Implementation Roadmap

This roadmap is aligned with `references/spark_v2_export.txt` and the local repository audit. The v2 export describes a separate reference crate; WaseemOS must integrate against its own traits and persistence.

## Phase 0 — Complete the repository map and evidence audit (complete: documentation only)

**Verified:** GatewayState, ChannelManager, AiProvider factory, AgentTool/ToolRegistry, skill/plugin composition, RPC, config and subsystem persistence, Docker sandbox, and relevant test locations are mapped in 15_COMPLETE_SYSTEM_MAP.md. Slot coverage is in 09_STARTUP_ADAPTER_SLOTS.md. Source-path, link, 20-base-plus-3-channel slot, upgrade-ID, diagram-source and status-claim checks were completed on 2026-12-28. No implementation tests were run for this documentation-only gate.

**Gate:** do not introduce a second manager before the first-host contract and channel stop/send semantics are settled.

## Phase 1 — Contract and first-host decision (documented)

The source-backed first-host contract, exact stop/send ordering and required Phase 2 evidence are in 16_PHASE_1_CHANNEL_HOST_CONTRACT.md. The WaseemOS-specific plan has 20 Spark base slots plus three existing-channel slots. Future package execution mode, grant persistence and non-channel RPC remain later decisions.

**Gate:** implementation must follow the RFC and pass the focused matrix in 07_TEST_PLAN.md plus the detailed Phase 2 checks in 16_PHASE_1_CHANNEL_HOST_CONTRACT.md. The RFC is a design artifact, not test evidence.

## Phase 2 — First channel bridge (complete)



Implemented one per-channel actor, a 16-command mailbox, a shared 64 MiB outbound budget, confirmed-connect admission, stop/send ordering and restart through the same owner. Workspace gates pass: format check; 60 test suites with 398 passed, 0 failed and 7 ignored; strict locked all-target/all-feature Clippy; and all-target build. Evidence is linked from the folder README.

No live credential-dependent delivery is claimed. Phase 3 adds only truthful read-only catalog discovery.

## Phase 3 - Read-only truthful slot catalog (implemented)

The source-backed implementation contract is in 17_PHASE_3_SLOT_CATALOG_CONTRACT.md. The authenticated `adapters.slots.list` RPC exposes 23 stable identities with exact source refs; the CLI provides `waseemos adapters slots list` and `--json`. Channel config/connection facts and tool capability come from their existing owners.

**Verified:** exact ID/mapping tests; secret-safe channel configuration and live-state checks; non-network identities stay unimplemented/capability-only; authenticated real-WebSocket coverage and a CLI renderer test. Full workspace tests, strict Clippy, all-target build, format and docs checks passed; see `../../verification/verification-p3-slot-catalog-2026-12-28.json`.

## Phase 4 — Trust, artifact identity and authorization

The source-backed readiness audit and contract are in 18_PHASE_4_READINESS_AND_TRUST_CONTRACT.md. `waseemos-adapters` implements strict package identity, deterministic digests, Ed25519 approval verification, durable public-key/approval/grant storage, revocation, monotonic policy revision and exact-version permission checks. Local CLI management is wired, including independent fingerprint confirmation before trusting a public key. The Phase 5 host performs exact-grant enforcement on every one-shot invocation; no persistent lifecycle is implied.

**Implemented:** the Gateway one-shot host reloads and verifies the exact package, then checks the current signed exact-version permission grant on every call. Durable trust records and local operator CLI are present. Protected trust-root recovery and persistent lifecycle authorization remain open. Evidence: `../../verification/verification-p4-trust-primitives-2026-12-28.json` and `../../verification/verification-p5-wasi-host-2026-12-29.json`.

## Phase 5 — Package store, slot binding and host contract

**Implemented slice:** immutable, digest-addressed package install/list plus a restricted one-shot WASI Preview 1 host are available through `waseemos adapters packages install|list|run`. The host revalidates the exact digest and grant before executing through Wasmtime; it has no inherited filesystem, environment, or network access and enforces fuel/memory/I/O limits.

**Still open:** mutable slot bindings, store retention/uninstall policy, filesystem permission hardening, full API/platform compatibility, capability bridges for network/service operations, and persistent Gateway lifecycle/control integration. Existing channels remain owned by ChannelManager. The live catalog and Web/TUI screens are read-only; the Gateway call path executes one-shot approved WASI commands. See `19_PHASE_5_PACKAGE_STORE_CONTRACT.md`.

**Acceptance:** immutable exact-version package bytes; path and symlink escape rejection; host execution denied unless identity, trust, target and grants pass; lifecycle/concurrency conformance; bounded resources; an explicit supported-platform matrix. Package storage and bounded one-shot host checks are implemented; persistent lifecycle and capability bridge acceptance remain open.

## Phase 6 — Journal, recovery and verified upgrades

Journal durable transitions before action. Recover interrupted states without restoring stale process handles or claiming `ACTIVE`. Stage and health-check a trusted candidate while the current version serves, switch dispatch briefly, drain the old version and revalidate trust and grants during rollback.

**Acceptance:** crash injection, corrupt/truncated journal handling, tamper rejection, failed candidate preservation, in-flight drain, rollback verification and no false active status after restart.

## Phase 7 — Skill registry and build worker

Keep skill content distinct from executable code. Reuse the current per-run loader unless a tested runtime update contract requires more. Expose only allowlisted build actions through a dedicated worker API.

**Acceptance:** real build report and digest, timeout, bounded/redacted output, missing-toolchain error, workspace traversal rejection and proof that gateway secrets are not present in the worker environment.

## Phase 8 — Operations and platform expansion

Add health supervision, eventing, traces/metrics, approval queue, cancellation, schema-validated calls, conformance harness and additional execution hosts in separate increments.

**Acceptance:** each host passes shared conformance; platform support claims are backed by CI runs; unsupported targets stay unavailable with remediation.

## Order and stop conditions

1. Phases 0, 1, 2 and 3 are complete and have local evidence where applicable.
2. Phase 4 must pass before a third-party package can be installed or executed.
3. Phase 5 must define the real package/binding/store/host owners before Phase 6 journal or upgrade work begins.
4. Do not implement all 23 proposed slot identities independently. Existing channels remain under ChannelManager.
5. Do not add WASM, remote workers, canary routing or multi-tenant quotas before a real host and durable lifecycle exist.
6. No phase is marked complete from a plan or a reference-export test count. Record commands and results from this repository.
