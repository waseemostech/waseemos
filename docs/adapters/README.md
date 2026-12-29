# WaseemOS Autonomous Adapter Ecosystem

This documentation describes the adapter capabilities actually implemented in WaseemOS and the separately labelled future lifecycle design. The Spark v2 export in `references/spark_v2_export.txt` is an external reference, not local implementation evidence.

## Current implementation

- `adapters.slots.list`: authenticated, read-only catalog of 23 source-backed slot identities. It reports independent facts and does not start, install or configure integrations.
- Trust store: SQLite-backed trusted public keys, signed approvals, revocations, policy revision and exact-version permission grants. WaseemOS does not store an approval signing private key.
- Package store: approved package bytes are installed immutably under content-addressed paths and rechecked for integrity.
- WASI host: CLI and authenticated `adapters.packages.run` execute a bounded, one-shot WASI Preview 1 command with exact grant checks, fuel/memory/I/O limits and no host network/filesystem access.
- Web and TUI show the live slot catalog. They do not claim persistent connection state or host-service capability access.

Still unimplemented: mutable slot bindings, persistent adapter start/stop/health, network/service and credential brokers, journal/recovery, upgrade/rollback, and cross-platform conformance.

Channels, providers, tools, skills and executable packages have different owners and contracts; the plan preserves those boundaries.

## Read in this order

| Document | Purpose |
|---|---|
| ../../WORK.md | Binding project charter, staged execution rule and real-only evidence standard |
| ../../.vscode/extensions.json | Optional local Mermaid Preview recommendation for Visual Studio Code |
| 00_REPOSITORY_AUDIT_AND_START_PLAN.md | Current code evidence, decisions, open questions and concrete phase order |
| 15_COMPLETE_SYSTEM_MAP.md | Full current source map, runtime flows, slot mapping, future ownership and failure behavior |
| 16_PHASE_1_CHANNEL_HOST_CONTRACT.md | Exact first-host contract, per-channel actor design, stop/send order and Phase 2 acceptance |
| 17_PHASE_3_SLOT_CATALOG_CONTRACT.md | Source-backed read-only catalog and truthful status contract for Phase 3 |
| 18_PHASE_4_READINESS_AND_TRUST_CONTRACT.md | Source-backed Phase 4 readiness audit and trust-before-execution dependency gates |
| 19_PHASE_5_PACKAGE_STORE_CONTRACT.md | Immutable package storage, restricted WASI execution, CLI commands, integrity checks and remaining Gateway boundary |
| 01_ARCHITECTURE.md | Target architecture principles and lifecycle model |
| 02_ADAPTER_PROTOCOL.md | Proposed adapter metadata, states and operation contract |
| 03_SECURITY_MODEL.md | Proposed trust, permissions and isolation boundaries |
| 04_DYNAMIC_SKILLS_AND_RUST_WORKER.md | Skill and restricted build workflow design |
| 05_CROSS_PLATFORM.md | Platform capability and rollout design |
| 06_IMPLEMENTATION_ROADMAP.md | Evidence-gated implementation phases |
| 07_TEST_PLAN.md | Required conformance and release evidence |
| 08_IDE_AGENT_MASTER_PROMPT.md | Implementation rules for later coding increments |
| 09_STARTUP_ADAPTER_SLOTS.md | Proposed slot identities and truthful status |
| 10_API_AND_DATA_CONTRACTS.md | Proposed external API and persisted records |
| 11_DECISIONS_AND_OPEN_QUESTIONS.md | Resolved repository facts and remaining decisions |
| 12_NEXT_LEVEL_UPGRADES.md | v2 U1–U18 mapped against this workspace |
| 13_THREAT_MODEL.md | Current and required security boundaries |
| 14_ADR_LOG.md | Recorded repository-specific architecture decisions |
| diagrams/README.md | Mermaid diagrams, captions and local preview instructions |
| diagrams/01_existing_to_target.mmd | Implemented runtime and deferred lifecycle boundaries |
| diagrams/02_adapter_rollout.mmd | Current one-shot package execution and failure path |
| diagrams/03_channel_actor_stop_order.mmd | Implemented channel actor mailbox and stopped-send ordering |
| references/README.md | Provenance and handling of the unchanged Spark v2 source export |

## Evidence labels

- **Implemented here** means source was located in this workspace. It does not mean this pass ran the tests.
- **Partial here** means an adjacent capability exists but does not satisfy the complete adapter contract.
- **Proposed** means design only.
- **Reference-export claim** means references/spark_v2_export.txt describes code in its packaged reference crate. The crate is not in this workspace, so it is not evidence about WaseemOS.

Source input: references/spark_v2_export.txt is retained unchanged and is not treated as implementation evidence.

The phase plan is intentionally incremental. Every feature changes to implemented only after the source and its focused verification demonstrate it.
