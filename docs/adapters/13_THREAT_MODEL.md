# Adapter Ecosystem Threat Model

This document separates current WaseemOS controls from controls the persistent adapter ecosystem still needs. Package trust and one-shot WASI invocation exist; durable lifecycle and service connectivity do not.

## Assets and trust boundaries

- Gateway sessions, provider credentials, channel tokens and configuration.
- Agent tools that can read/write workspace data, start processes or control a browser/desktop.
- Plugin skill text and user prompts, which can influence tool selection but do not themselves install executable adapters.
- Future adapter packages, their manifests, build outputs, permissions and persistent lifecycle state.
- Future approval keys, grants, audit records and rollback versions.

Boundaries: user/UI to authenticated gateway RPC; agent runtime to tools/providers/channels; future adapter manager to execution hosts; build worker to the Core and its secrets; persisted state to runtime authorization.

## Threat table

| Threat | Current evidence | Required control before adapter release |
|---|---|---|
| Disconnected channel receives a new outbound call | Phase 2 per-channel actor closes send admission before stop drains accepted commands; disconnected sends are rejected by the manager. | Preserve the actor invariant; rerun lifecycle/concurrency gates when changing the channel host. Evidence: `../../verification/verification-p2-channel-actor-2026-12-28.json`. |
| Untrusted adapter code compromises Core | Wasmtime runs one-shot WASI Preview 1 modules with fuel/memory/I/O bounds and no preopened files, inherited env, or network imports. This does not yet provide Gateway lifecycle, host-call capabilities, or cross-platform conformance. | Keep imports narrow; recheck grants on each call; add Gateway lifecycle, capability bridges, teardown and shared host conformance before marking a connection active. |
| Adapter claims capabilities it was not granted | Strict manifests and signed approvals bind declared permissions to the exact package digest/version; the CLI and Gateway runner authorize the named permission for every one-shot invocation. There is no general capability broker or persistent adapter call API. | Keep permission checks at each host call and add a broker only with a narrow reviewed capability contract. |
| Package changes after approval | The immutable store recomputes package identity; install and run reject digest/approval mismatch and list reports integrity status. | Preserve exact-byte verification at every future lifecycle transition and rollback. |
| Skill prompt text asks for unsafe actions | Plugin packs contribute skill text to new agent runs; skills do not provide tools, but instructions can still steer existing tools. | Keep tool policy outside skill content, validate actual tool names, preserve approval gates and record provenance. |
| Build process reads Core secrets or escapes workspace | Docker sandbox applies bounded resources and no network; it is not the planned build worker. | Dedicated worker with allowlisted operations, clean environment, workspace containment, timeout/kill, output redaction and no signing key access. |
| Credential disclosure | Config/env credentials and gateway mounted-token support exist; no adapter credential vault handle was found. | Do not place secrets in manifests, skill files, logs or build output; pass short-lived scoped handles through a broker. |
| Crash leaves adapter reported active incorrectly | No adapter journal/recovery found. | Write-ahead lifecycle journal and deterministic recovery; do not auto-report active before verified host start and health. |
| Failed update takes down healthy adapter | No executable adapter upgrade path exists. The skill-pack updater stages and renames data but is not an adapter host and has no startup journal recovery. | After trust and package/host ownership exist, stage and health-check the exact trusted candidate before atomic routing switch; rollback through the same signature and grant checks. |
| Malicious or revoked signing authority | Trusted public keys, key revocation, approval verification and monotonic policy revision are persisted. No WaseemOS signing private key is stored or used. | Protect the operator's external signing workflow and define trusted-key recovery/rotation procedures. |
| Resource exhaustion or noisy neighbor | Docker command sandbox has limits; no adapter host quotas or tenant model found. | Per-adapter CPU/memory/call limits and future per-tenant quotas; test saturation isolation. |
| Audit data leaks secrets or grows without bound | Existing subsystem logging and redaction exist; adapter audit/retention rules do not. | Key-pattern and known-secret redaction, bounded/retained storage policy, access control and tamper-evident events. |

## Release gates

1. No untrusted adapter executes in the Core process.
2. An inactive, stopped or revoked adapter cannot receive new calls.
3. Every capability is authorized against the exact installed version.
4. Failed validation, build, signature, health check or upgrade never returns an active success result.
5. Worker output and audit events contain no secret values.
6. Recovery and rollback tests pass before auto-start is enabled.
7. Platform support is stated only for targets that pass their host conformance suite.
