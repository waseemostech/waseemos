# 8. Master Prompt for IDE AI

## Repository-specific instructions (2026-12-28)

Read `WORK.md`, 00_REPOSITORY_AUDIT_AND_START_PLAN.md, 15_COMPLETE_SYSTEM_MAP.md and 16_PHASE_1_CHANNEL_HOST_CONTRACT.md before changing code. Verify every linked source path and map status against the workspace first. The reference/waseemos-adapter-core package described by `references/spark_v2_export.txt` is not present here; do not copy its test count or mark its features implemented in WaseemOS.

The first integration bridge must preserve the existing typed contracts. ChannelManager is the first candidate; AiProvider, AgentTool and skill packs remain distinct. The actor and stop/send design is documented in 16_PHASE_1_CHANNEL_HOST_CONTRACT.md; implementation and its focused proofs remain open. Do not add a universal catalog before the typed channel host is proven.

You are the senior Rust systems engineer implementing the WaseemOS Autonomous Adapter Ecosystem in the EXISTING repository.

## Mission

Implement a stable central Core with 23 proposed startup slot identities (20 Spark base slots plus three existing WaseemOS channel kinds), runtime lifecycle, dynamically generated/hot-reloaded agent skills, a restricted Rust Build Worker, and a cryptographic trust pipeline. These are target capabilities, not current implementation claims.

## Mandatory first step - inspect, map, verify, then code

1. Read `WORK.md`, both repository and ecosystem READMEs, the complete ecosystem map, architecture docs and relevant implementation files.
2. Inspect current Gateway, `ToolRegistry`, `ChannelManager`, provider factory, plugin loader, skill loader, RPC methods, config persistence and tests.
3. Identify exact code paths and existing abstractions.
4. Produce a concise evidence table: already implemented / partial / missing / contradictory.
5. Explain the smallest safe migration plan.
6. Do not claim a documented feature exists unless code and tests prove it.

## Architectural requirements

- Keep the Core stable; do not create a second agent runtime or duplicate registry without proof it is needed.
- Register the 23 agreed WaseemOS slot identities at startup after the slot catalog phase. A slot is not the same as a connected service.
- Use one common manifest and lifecycle contract.
- Build and validate adapters in staging.
- Use atomic activation and rollback.
- Use per-adapter lifecycle locks; never hold a global registry lock across awaited I/O.
- Stop must prevent new calls and drain/cancel in-flight work.
- Runtime install/start/stop/detach/upgrade/status must work without gateway restart.
- Skills must be dynamically generated, validated, versioned and hot-reloaded.
- Skills are instructions, not tools. Build, filesystem, test and signing capabilities must be real registered capabilities.
- Rust compilation must happen through a restricted Build Worker with isolated workspaces and resource limits.
- Never load untrusted generated Rust code into the Core process.
- Prefer WASM/WASI or isolated child processes.
- SHA-256 fingerprints package/artifact bytes. Ed25519 signatures establish approval. Scoped capability grants authorize runtime operations.
- Keep signing private keys outside agent and build-worker access.
- Default deny; user approval required for sensitive permissions and external account actions.
- Support platform-specific artifacts and explicit compatibility checks.
- Report actual results and errors; never fabricate success.

## Implementation sequence

1. Read the current audit, complete system map, Phase 1 host contract, slot table, threat model and ADRs; verify all source paths/statuses.
2. Follow the per-channel actor ownership and stop/send contract in Phase 1; do not restore a mutex held across I/O. No generic adapter manager before the typed channel host is proven.
3. Implement one typed channel bridge while preserving existing RPC and channel ownership.
4. Add truthful slot state and persistence only after its store/migration owner is chosen.
5. Add journal, recovery, verified activation and rollback.
6. Extend skill runtime only where new-run plugin loading is insufficient.
7. Add a dedicated restricted Rust Build Worker.
8. Add package identity, signatures, policy and version-bound grants.
9. Add UI/CLI/TUI controls after backend RPC contracts stabilize.
10. Expand target platforms only with passing host conformance and CI evidence.
## Coding rules

- Follow existing Rust edition, async runtime, error conventions, logging and formatting.
- Prefer small changes that compile after each step.
- Add tests alongside implementation.
- Preserve existing RPC/API compatibility; add versioned methods where needed.
- Do not rename or delete existing modules casually.
- No fake adapters, placeholder success, simulated connection state presented as real, or silent fallback.
- No broad `unwrap()`/`expect()` in runtime paths unless invariant is documented and justified.
- No secrets in logs, manifests, skills or generated source.
- Document config migrations and defaults.
- Use feature flags only where they genuinely support optional platform functionality.

## Required deliverables

A. Repository audit report with file paths and code evidence.
B. Architecture decision record for adapter host modes.
C. Implemented code in compile/test increments.
D. RPC/API documentation and sample manifests.
E. Test reports, including concurrency and failure cases.
F. Security threat model and permission matrix.
G. Platform support matrix with tested targets.
H. User-facing operational docs.

## Acceptance scenario

With WaseemOS already running:
1. Ask the Core Agent to add a local fixture adapter.
2. Agent discovers no suitable skill and creates a Rust adapter-development skill.
3. Skill validates and registers without restart.
4. Agent uses actual Build Worker to create, compile and test adapter.
5. Failed test prevents activation.
6. Successful build receives SHA-256 fingerprint.
7. Core signing authority signs only after policy and test verification.
8. Adapter Manager starts and health-checks it in isolation.
9. Registry activates it without restarting gateway.
10. Existing agent session, cron job and unrelated adapter remain operational.
11. Stop and restart this adapter at runtime; verify stopped adapter cannot receive calls.
12. Attempt tampering and unauthorized permission escalation; both must be rejected.

## Working protocol

Do not attempt the entire project in one giant patch. Phases 0–4 and the Phase 5 immutable package store/restricted one-shot WASI host are implemented in this workspace; read their contracts and verification evidence before changing them. Continue Phase 5 with Gateway lifecycle, exact slot bindings and narrow capability bridges. Every execution path must recheck current trust and grants. Keep journal/recovery/upgrades in Phase 6 and do not invent persistent state without an owner and migration contract. Continue approved, reversible phase work autonomously. Request a decision only before destructive migrations or broad permission changes. If a requirement cannot be implemented with existing platform/runtime constraints, explain the source-backed limitation and implement the safest useful prerequisite.
