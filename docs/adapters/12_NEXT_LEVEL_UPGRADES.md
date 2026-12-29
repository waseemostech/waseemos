# Reference upgrade coverage

This table maps the Spark v2 export's U1–U18 labels to the current WaseemOS source. Spark's status is not WaseemOS evidence. Detailed contracts and remaining work are in the local roadmap and phase documents.

| ID | Capability | WaseemOS status |
|---|---|---|
| U1 | Write-ahead lifecycle journal and crash recovery | Not implemented. The one-shot runner has no persistent runtime lifecycle to recover. |
| U2 | Check grants at activation and each call | Exact-version permission authorization is checked for each one-shot CLI/Gateway invocation. Persistent activation checks do not exist. |
| U3 | Default-deny policy and risk score | Execution fails without a valid signed approval and exact permission grant. Risk scoring and a general policy decision engine are not implemented. |
| U4 | Signed approval bound to package digest and permissions | Implemented with Ed25519 approval verification and durable trusted-key, approval, revocation and grant records. |
| U5 | Catalog-validated, versioned skill registry and atomic reload | Existing workspace/plugin skills are loaded for new runs. Immutable skill registry and hot reload are not implemented. |
| U6 | Restricted Rust build worker | Not implemented. The Docker-backed `sandbox_exec` tool is a separate bounded command capability, not this API. |
| U7 | Concurrency-safe lifecycle | Implemented for existing channels through typed per-channel actors. Generic package lifecycle and activation concurrency are not implemented. |
| U8 | Side-by-side activation, drain and rollback | Not implemented. |
| U9 | Persisted mutable slot state machine | Not implemented. The 23-entry slot catalog is read-only and source-backed. |
| U10 | Adapter event bus and health state | Gateway events/observability exist for other domains. No adapter lifecycle health state or adapter event stream exists. |
| U11 | Schema-validated streaming/cancellable adapter calls | One-shot bounded JSON stdin/stdout calls exist. Schema validation, streaming and per-call cancellation are not implemented. |
| U12 | Attested remote build worker | Not implemented. |
| U13 | Metered WASM host | A bounded WASI Preview 1 command host enforces fuel, memory and I/O limits. Component model, host capability imports and cross-platform conformance are not implemented. |
| U14 | Canary rollout and automatic rollback | Not implemented. |
| U15 | Multi-tenant adapter quotas | Not implemented; existing agent concurrency limits are not tenant-scoped adapter quotas. |
| U16 | Adapter autonomy levels and approval queue | Not implemented. Signed operator approvals are imported locally; command execution approvals are a separate feature. |
| U17 | Adapter lifecycle traces, metrics and correlation IDs | General Gateway observability exists. Adapter lifecycle-specific tracing/metrics are not implemented. |
| U18 | Shared execution-host conformance harness | Not implemented. Focused adapter unit/integration tests exist; they are not a multi-host conformance suite. |

## Evidence

- Trust primitives and package-store/WASI checks: [Phase 4 verification](../../verification/verification-p4-trust-primitives-2026-12-28.json), [Phase 5 verification](../../verification/verification-p5-wasi-host-2026-12-29.json).
- Channel actor and slot catalog behavior: [Phase 2 verification](../../verification/verification-p2-channel-actor-2026-12-28.json), [Phase 3 verification](../../verification/verification-p3-slot-catalog-2026-12-28.json).
