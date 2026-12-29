# Repository Audit and Start Plan

- **Snapshot:** 2026-12-29 working tree
- **Repository:** WaseemOS Rust workspace; baseline HEAD `aebe08c`, with subsequent Phase 2/3 source and verification recorded in the working tree
**Inputs read:** `WORK.md`, root `README.md`, the existing 01–11 blueprint, `references/spark_v2_export.txt` (v2 design export), and current source files cited below

## Executive summary

The v2 plan is design input; its reference implementation is not present in this workspace. WaseemOS has a read-only slot catalog, durable SQLite trust/grant management, signed approvals, a digest-addressed package store, a restricted one-shot WASI Preview 1 host and an authenticated Gateway call path. It still has no mutable slot binding, persistent adapter lifecycle, service/network capability bridge or lifecycle journal. Reference-export claims are not WaseemOS implementation evidence.

WaseemOS already has useful runtime extension points:

- ChannelManager supports runtime channel registration and start/stop.
- The provider factory creates an AiProvider for each agent run.
- Agent tools have a typed AgentTool interface and a per-gateway ToolRegistry.
- Plugin packs install, enable and remove skill bundles through RPC. Enabled skills are read while a new agent run is assembled.

These systems have different contracts. The upgrade should add a small adapter integration layer around existing traits, then prove one adapter end to end. It should not replace the channel, provider, tool and skill registries with one untyped runtime.

## Evidence table

Status describes the current WaseemOS workspace at the snapshot above. “Present” means source exists; tests listed in the repository were not run as part of this documentation pass.

| Area | Current evidence and status | Gap against the v2 target |
|---|---|---|
| Gateway composition | Present: GatewayState constructs ToolRegistry, ChannelManager, PluginManager, cron and session services. See crates/waseemos-gateway/src/runtime.rs: GatewayState::new. | No adapter manager, slot registry, adapter journal or startup recovery hook. |
| Channels | Present: ChannelManager stores each Channel in a per-channel actor with a bounded mailbox. The map/admission locks are short and released before I/O. Stop closes send admission before draining earlier accepted commands, and the registration remains available for restart. See crates/waseemos-channels/src/manager.rs. Phase 2 evidence is in `../../verification/verification-p2-channel-actor-2026-12-28.json`. | This remains a typed channel manager, not a generic package lifecycle. It does not add package state, journal or third-party execution. Snapshot freshness and limits are documented in the channel contract. |
| Providers | Present: AiProvider is a streaming trait, and create_provider selects an implementation from provider/model configuration. See crates/waseemos-providers/src/provider.rs and factory.rs. Provider construction happens per run in GatewayState::run_text. | No installable provider package, health/upgrade lifecycle or shared adapter host. Providers should remain a distinct host kind. |
| Agent tools | Present: AgentTool and ToolRegistry expose a known set of tools; the registry is created during GatewayState::new and cloned/configured for runs. See crates/waseemos-agent/src/tools/mod.rs. | No general live tool package registry. SkillsTool is attached to each run; this does not make arbitrary tools hot-pluggable. |
| Skills and plugins | Present: SkillsManager loads workspace skills and merges PluginManager.enabled_skills while each run is created. Plugin RPC includes list/install/install_git/update_git/set_enabled/remove. See crates/waseemos-agent/src/skills.rs, crates/waseemos-gateway/src/plugins.rs and control.rs. | New runs see the current skill files; in-flight runs hold a selected runtime snapshot. There is no versioned, catalog-validated, signed skill registry with explicit reload/rescan operations. |
| Build and isolation | Present: sandbox_exec invokes Docker with network disabled, read-only root, dropped capabilities, no-new-privileges, bounded memory/CPU/PIDs, timeout and bounded output. A separate Wasmtime WASI Preview 1 host runs approved one-shot packages with fuel/memory/I/O limits. | Neither is an allowlisted Rust Build Worker API. WASI has no network/filesystem capability bridge, and adapter signing remains an external trusted operation. |
| Security and secrets | Present: gateway auth supports configured/env credentials and an optional mounted gateway-token reader; provider/channel configuration supports API keys/tokens and environment overrides. `waseemos-adapters` verifies digests/approvals and persists trusted keys, revocations, grants and policy revision in SQLite. CLI and Gateway package execution recheck exact signed grants. | No credential-vault handle or service/network capability broker exists. Existing exec approvals are command approvals, not adapter package approvals. |
| Persistence | Present: config is loaded as JSON/JSON5 and saved atomically; cron and webhook services use SQLite. See config/io.rs, gateway/cron_scheduler.rs and gateway/webhook_store.rs. | No single workspace migration framework or adapter persistence schema was identified. Choose storage by following the owning subsystem rather than copying the reference JSON layout blindly. |
| RPC and status | Present: gateway control RPC exposes provider, plugin, auth and status methods; channel RPC routes to runtime lifecycle. Authenticated `adapters.slots.list` and exact-package `adapters.packages.run` have gateway coverage. See gateway/control.rs, protocol.rs and ws_handler.rs. | No mutable slot-binding/start/stop RPC, package approval queue or service/network capability bridge. `auth.status`/`auth.login` currently handles Codex only. |
| Verification and reference package | Phase 2–5 source evidence is recorded in `../../verification/verification-p2-channel-actor-2026-12-28.json`, `../../verification/verification-p3-slot-catalog-2026-12-28.json`, `../../verification/verification-p4-trust-primitives-2026-12-28.json` and `../../verification/verification-p5-wasi-host-2026-12-29.json`. | These local records cover the documented slices, not persistent lifecycle, upgrades or external provider/channel delivery. The Spark reference adapter crate and its claimed 51-test conformance suite are absent from this workspace. |

## Repository-specific decisions

1. **Keep host contracts typed.** Channel, model provider and agent tool lifecycles differ. Any future AdapterHost facade must bridge a specific existing trait and preserve its current API.
2. **Use ChannelManager as the first typed host.** The first Phase 2 slice moves channel ownership into one actor per channel, rejects sends until confirmed connected, and defines stop/send ordering and restart behavior. Expand only after the uncovered edge cases are verified.
3. **Keep plugin skills separate from executable adapters.** A skill is prompt/workflow content. Plugin install does not install native code. Preserve that boundary in naming, UI and permission checks.
4. **Do not call Docker sandbox an adapter build worker.** It can be reused only behind a narrower, purpose-built build API after its inputs, workspace, image and reports are explicitly controlled.
5. **Do not claim signatures, grants, WASM isolation or crash recovery until code and tests exist in this workspace.**
6. **Prefer existing persistence owners.** The current code has atomic config writes and subsystem SQLite stores, not a single general migration system.
7. **Windows is the current development environment, not a support claim.** The required product platforms and target-specific CI evidence remain to be decided.

## Architecture and runtime boundary

The target integration should preserve current domain systems and add a thin catalog/control plane. A slot records an available integration identity; it never proves credentials, a running service or healthy connectivity.

See diagrams/01_existing_to_target.mmd for the architecture view and diagrams/02_adapter_rollout.mmd for the staged flow.

## Roadmap

### Phase 0 — Complete repository map and evidence audit: complete (docs-only)

The subsystem audit is in this file. The complete file-level map, slot coverage, candidate source tree, security boundaries and acceptance criteria are in 15_COMPLETE_SYSTEM_MAP.md and linked docs. The cross-check resolved all 56 original source-file references; the adapter crate now exists for trust primitives, while the build-worker crate remains proposed. Local Markdown links/fences, 20 Spark base slots plus three WaseemOS-specific slots and U1–U18 coverage were checked on 2026-12-28. All three Mermaid source files were reviewed; no Mermaid renderer is installed, so no rendered-output claim is made. This was a documentation gate; the trust primitive code and focused verification are recorded separately.

### Phase 1 — Contract and first-host decision

The channel contract and implementation limits are in `16_PHASE_1_CHANNEL_HOST_CONTRACT.md`. It preserves the existing `Channel` trait and RPC surface. It does not claim a package manager or third-party execution sandbox. Package, trust, persistence, future host-mode and non-channel API decisions remain isolated for later phases.

**Acceptance:** Phase 2 must meet the focused test matrix in the Phase 1 contract and preserve existing channel/RPC behavior. No generic slot registry is implemented as part of the actor refactor.

### Phase 2 — Channel actor ownership (complete)

- Implemented one actor per channel with a 16-command bounded mailbox, short map/admission locks and a shared 64 MiB outbound budget.
- Existing channels.start/stop/status behavior remains compatible; stop closes send admission before draining accepted work and preserves restart.
- Verified: full workspace tests (60 suites, 398 passed, 0 failed, 7 ignored), strict locked all-target/all-feature Clippy, all-target build and format check. Gateway lifecycle and CLI channel tests are included. Exact commands and toolchain evidence are in `../../verification/verification-p2-channel-actor-2026-12-28.json`.
- No live external channel delivery is claimed. Phase 3 adds authenticated read-only slot discovery; no adapter delivery or package lifecycle is implied.

### Phase 3 - Read-only slot catalog (implemented)

- Implemented 23 static descriptors behind authenticated `adapters.slots.list` and `waseemos adapters slots list [--json]`; source refs and filters match 17_PHASE_3_SLOT_CATALOG_CONTRACT.md.
- Channel config and connected state are sampled from RuntimeSettings and ChannelManager; tool capability is derived from the current registry/policy. Secrets and paths stay private.
- No catalog persistence or duplicate health state was added. Mutable bindings wait for a real package owner.
- Acceptance coverage includes exact ID/mapping tests, secret-redaction tests, authenticated real-WebSocket requests, connected BlueBubbles fixture state and CLI renderer output.

### Phase 4 onward — dependency-correct sequence

The original sequence put executable upgrades before package trust. The source-backed correction is in `18_PHASE_4_READINESS_AND_TRUST_CONTRACT.md`: Phase 4 establishes artifact identity and authorization; Phase 5 selects package/binding/store and host owners; Phase 6 implements journal, recovery and verified upgrades. The roadmap file contains the acceptance gates for Phases 4–8. No third-party package execution is allowed before trust checks pass.

## Open product and integration questions

| Question | Evidence found | Decision still needed |
|---|---|---|
| First executable adapter host | A restricted Wasmtime/WASI Preview 1 one-shot host runs approved modules with bounded memory/fuel and no network, filesystem mounts, or inherited environment. | Gateway-managed lifecycle, bindings, network/service capability bridges and supported-platform evidence remain open. |
| Channel runtime ownership | ChannelManager supports runtime registration/start/stop. | Whether a future facade owns transition state or delegates all lifecycle state to ChannelManager. |
| Secret vault | Config/env values and a mounted gateway token helper exist. | API for short-lived credential handles; key storage for package signer. |
| Background supervision | CronService exists for scheduled jobs. | Whether a separate health supervisor is needed; cron is not proof of adapter health supervision. |
| RPC and auth | Authenticated gateway control RPC exists; plugin/provider controls exist; Codex login is provider-specific. | Stable adapters.* methods, authorization scopes and approval UX. |
| Persistence | Atomic JSON config plus SQLite subsystem stores. | Owner and schema/version strategy for adapter records, journal and grants. |
| Platform priority | Windows is the current development workspace. | Required Windows/Linux/macOS/Android support and target-specific CI gates. |
| Autonomy and approvals | Command execution approvals exist. | L0–L3 policy, vendor trust and which adapter permissions require human approval. |
| Audit retention | Several subsystem logs/databases exist. | Retention, pruning, operator access and deletion rules. |

## Start decision

Phases 0–5 have implemented slices documented above and in their evidence records. Mutable slot persistence, persistent Gateway lifecycle, service/network capability bridges, journal/recovery, verified upgrades and full platform support remain open.
