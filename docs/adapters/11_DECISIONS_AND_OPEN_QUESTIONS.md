# Decisions and Open Questions

This document replaces assumptions from the original blueprint with facts found in the current WaseemOS workspace. Full evidence and path references are in 00_REPOSITORY_AUDIT_AND_START_PLAN.md.

## Resolved from repository evidence

| Topic | Current finding | Decision |
|---|---|---|
| Runtime channel changes | ChannelManager supports registration and start/stop while the gateway is live. | Use it as the first bridge candidate; do not create a duplicate channel manager. |
| Stop and dispatch | Stop retains the registered actor for restart. `send_message` rejects unless admission is open; stop closes admission before queuing its marker behind accepted work. | Phase 2 stop/send ordering, queue saturation, cancellation and restart cases pass; exact workspace evidence is linked in the folder README. |
| Lock ownership | Map and short admission locks are released before channel I/O. One actor owns each mutable `Channel`; commands use a bounded mailbox. | Keep one owner task per channel and preserve `WORK.md` G5. |
| Phase 3 catalog storage | Source audit found seven channel configs already persisted by `RuntimeSettings`, while tools have no adapter health lifecycle and no custom package/binding store exists. | Use static descriptors and source-derived status; do not add a duplicate persisted catalog or health cache. The detailed contract is in `17_PHASE_3_SLOT_CATALOG_CONTRACT.md`. |
| Provider contract | AiProvider is a separate streaming trait selected by create_provider for each run. | Keep provider lifecycle typed and separate from channel lifecycle. |
| Tool contract | AgentTool and ToolRegistry are separate from skills and channel adapters. Registry is assembled in GatewayState and cloned/configured for runs. | Do not advertise arbitrary tool packages as hot-pluggable. |
| Skill updates | Workspace and enabled plugin skills are loaded while assembling a new run; selected runtime state belongs to that run. | Document that edits affect new runs; do not claim in-flight runs hot reload. |
| Plugin meaning | PluginManager installs skill bundles and has RPC for install/update/enable/remove. | Keep plugin packs distinct from executable adapter packages. |
| Build isolation | Docker sandbox tool has explicit resource restrictions; it is not a Rust build-worker API. | Build worker remains a separate design item. |
| Adapter persistence | Config has atomic JSON writes; cron and webhook stores use separate SQLite databases; sessions own file-backed state. No shared adapter migration owner exists. | Select one adapter store/migration owner in Phase 5 before package, binding or journal records are added. |
| Package trust ordering | `waseemos-adapters` verifies package digests/signatures, stores keys/approvals/grants in SQLite, and runs approved WASI Preview 1 calls in a restricted one-shot host. No Gateway execution path or service/network capability bridge exists. | Keep runtime calls gated on exact-version grants; integrate host through Gateway lifecycle and add explicit capability bridges before claiming live service connectivity. See `18_PHASE_4_READINESS_AND_TRUST_CONTRACT.md` and `19_PHASE_5_PACKAGE_STORE_CONTRACT.md`. |
| Reference code | The reference/waseemos-adapter-core path is absent from this workspace. | Treat its reported tests and implementation as external design evidence only. |

## Open product choices

1. Gateway lifecycle and slot bindings: define start/stop/call/status ownership around the restricted one-shot WASI host without reimplementing existing ChannelManager/provider/tool owners.
2. Secret vault: define short-lived credential handles and where package signing keys live.
3. Storage: choose the authoritative store and schema migration/versioning for slots, journal and grants in Phase 5.
4. RPC: define adapters.* method names, structured error compatibility and operator authorization.
5. Platform matrix: Windows is the current development environment; supported product targets require target-specific CI evidence.
6. Autonomy: decide L0–L3 approval behavior, trusted vendors and permissions that can never auto-approve.
7. Audit retention: define retention and operator deletion policy for lifecycle, build and approval records.
8. Health supervision: decide whether to add a dedicated supervisor; existing CronService is not proof of one.

## Decisions not carried over as implementation

Spark's 20 base slots plus the three WaseemOS channel slots, Ed25519 approval record, exact package digest rules, policy scoring, signature-bound grants, journal replay, remote attestations and WASM limits remain proposed until implemented and verified in this workspace.
