# Architecture Decision Records

## ADR-001 — Preserve typed integration hosts

**Status:** Accepted

**Date:** 2026-12-28

Channel, model-provider, agent-tool and skill contracts are distinct in the current code. The ecosystem will bridge existing traits incrementally rather than replacing them with one untyped runtime.

**Reason:** ChannelManager, AiProvider/create_provider, ToolRegistry and SkillsManager have different call and lifecycle semantics. A generic API must not erase those distinctions or duplicate an existing manager.

**Consequence:** The first host bridge targets ChannelManager. A shared catalog may later coordinate identities and status, but each execution host remains typed.

## ADR-002 — Define stopped-channel send behavior

**Status:** Accepted and implemented in Phase 2

**Date:** 2026-12-28

ChannelManager retains stopped channel registrations so they can restart. Per-channel actors own channel instances and bounded mailboxes. Send admission is closed before the stop marker drains previously accepted commands; sends while stopped or not connected are rejected.

**Evidence:** Phase 2 workspace gates and lifecycle behavior are recorded in `../../verification/verification-p2-channel-actor-2026-12-28.json` and `16_PHASE_1_CHANNEL_HOST_CONTRACT.md`.

## ADR-003 — Slot presence is not service health

**Status:** Accepted and implemented as the Phase 3 read-only catalog rule

A catalog slot is only an integration identity. It does not prove package installation, credentials, host start or health. The authenticated Phase 3 catalog exposes only source-backed facts and does not synthesize an active state. Evidence is recorded in `../../verification/verification-p3-slot-catalog-2026-12-28.json`.

## ADR-004 — Spark reference claims are not local implementation evidence

**Status:** Accepted

**Date:** 2026-12-28

`references/spark_v2_export.txt` describes a v2 reference crate and reports its implementation/test status. The reference/waseemos-adapter-core path is absent from this workspace.

**Consequence:** Use the export as design input only. WaseemOS status changes only when local source and local verification support the claim.

## ADR-005 — One actor owns each live channel

**Status:** Implemented in Phase 2 working tree; focused verification recorded in `16_PHASE_1_CHANNEL_HOST_CONTRACT.md`
**Date:** 2026-12-28

The channel registry may use a short map lock, but channel objects are owned by per-channel tasks and called through bounded mailboxes. No async mutex guard may remain held while a channel method awaits network or subprocess I/O. Stopping closes new-send admission before draining previously accepted work.

**Reason:** A per-channel Tokio mutex across async calls conflicted with `WORK.md` G5 and allowed stopped stateless channels to receive delegated sends. The actor implementation removes that mutex and centralizes send admission.

**Consequence:** ChannelManager keeps its typed API and existing `channels.*` surface. Actor queues are bounded to 16 commands per channel, with a shared 64 MiB outbound budget. The wider generic adapter ecosystem remains deferred. Phase 2 is complete with workspace evidence recorded in `verification/verification-p2-channel-actor-2026-12-28.json`.

## ADR-006 — Preserve all current channels in the slot plan

**Status:** Accepted and implemented in the Phase 3 catalog
**Date:** 2026-12-28

Keep the 20 Spark base slots and add three WaseemOS-specific channel identities: `signal`, `imessage` and `bluebubbles`. The target catalog has 23 proposed default identities.

**Reason:** The Spark list omitted three real channel implementations. Hiding or deleting working channel identities to preserve an external count would reduce current functionality.

**Consequence:** The local slot mapping is a documented extension of the Spark reference. Existing channel RPC/UI remains authoritative for mutations; the Phase 3 slot catalog is read-only.

## ADR-007 — Trust before executable package lifecycle

**Status:** Accepted dependency rule
**Date:** 2026-12-28

Third-party package execution may proceed only through the restricted WASI host after canonical artifact identity, signature/trust checks, revocation, default-deny policy and exact-version grants have an owner and passing tests. The first one-shot WASI host now satisfies that local boundary; Gateway lifecycle, service capability APIs and verified upgrades remain separate implementation gates.

**Reason:** Journaling and rollback can preserve lifecycle consistency, but they do not establish that code is approved or authorized. Existing command approvals and skill-pack Git metadata do not satisfy package trust.

**Consequence:** Phase 4 is trust and authorization, Phase 5 selects package/binding/store/host ownership, and Phase 6 implements lifecycle journal/recovery/upgrades. See `18_PHASE_4_READINESS_AND_TRUST_CONTRACT.md`.
