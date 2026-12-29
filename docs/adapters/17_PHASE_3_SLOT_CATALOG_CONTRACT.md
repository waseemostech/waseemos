# Phase 3 Contract: Truthful Slot Catalog

**Status:** Implemented and source-verified on 2026-12-28.
**Scope:** Read-only discovery over the 23 proposed slot identities, mapped to current WaseemOS owners.

## 1. Source findings

- `ChannelKind::ADAPTER_CHANNELS` contains seven real network channel kinds. `ChannelManager` owns their runtime connection state.
- `WaseemosConfig.channels` contains exactly those seven channel config structs. `RuntimeSettings::set_channel_enabled` already persists their `enabled` flags through the existing config owner.
- Config structs use `deny_unknown_fields`; adding an `adapters` subtree is a real schema change and requires updating the strict field inventory, round-trip tests, examples and UI/config contracts.
- Agent tools are assembled into `ToolRegistry`; the registry has no general “healthy/connected” lifecycle. A registered tool means the gateway can offer that operation, not that an external service is connected.
- The remaining proposed slot identities do not correspond to installable packages in this workspace. Some map to existing tools or the gateway transport; others have no implementation.
- No adapter slot database, package registry or persistent custom-slot owner exists today.

## 2. Decisions

| Decision | Contract | Reason |
|---|---|---|
| Catalog representation | Static, versioned descriptors in code. `registered` means the descriptor exists in the catalog only. | There are no mutable package or binding records to persist yet. |
| Identity count | Preserve 20 Spark base identities and add the existing `signal`, `imessage` and `bluebubbles` channels: 23 total. | Covers the plan and all seven actual channel implementations without fabricating packages. |
| Source mapping | Each descriptor names one source class: `channel`, `agent_tool`, `gateway_transport` or `missing`. | Prevents unrelated tools/providers/channels from being reported as one runtime type. |
| Runtime truth | Expose independent `implemented`, `configured`, `enabled`, `connected` and `platform_supported` fields when that source can prove them. Omit or label unknown fields; never infer health from registration. | Different host types do not share the same lifecycle or health signal. |
| Channel state | Derive `connected` from the live ChannelManager actor snapshot. Derive `enabled` from the current RuntimeSettings config snapshot. Report required configuration as a boolean without returning credential values. | Channel state already has live and persistent owners. |
| Tool state | Report a tool mapping and whether the tool is registered in the current gateway. Do not claim `connected` or external health for a tool unless its actual owner supplies that signal. | Tool registration and external service health are separate facts. |
| Missing slots | Report `implemented: false` and a stable `not_implemented` reason. | A catalog identity does not install or activate code. |
| Persistence | Do not persist catalog descriptors or derived runtime state in Phase 3. Keep existing channel enabled flags in their current config owner. | A new database or config subtree would duplicate existing truth and create unsupported user-editable state. Revisit mutable bindings when package identity and ownership are implemented. |
| Wire method | Add read-only authenticated `adapters.slots.list`, with an explicit response schema version and stable slot IDs. | Lets clients inspect real coverage without creating a second lifecycle API. |

## 3. Response contract

Request parameters are optional filters for source class and slot ID. An empty request returns all 23 descriptors in stable catalog order.

Each slot includes:

| Field | Meaning |
|---|---|
| `id`, `title`, `purpose` | Stable identity and user-facing description. |
| `source` | `channel`, `agent_tool`, `gateway_transport` or `missing`. |
| `source_refs` | Exact existing `ChannelKind`, AgentTool names or transport identifier backing this slot. Empty for an unmapped slot. |
| `implemented` | Whether this build contains the mapped implementation. |
| `available` | Whether the mapped owner is present in the live channel/tool registry. For a transport, whether that transport exists; false for missing slots. |
| `configured` | Whether the owning subsystem reports the required non-secret configuration; omitted when the source has no such contract. |
| `enabled` | Channel config flag for channel sources; whether all mapped AgentTools are currently allowed for tool sources. Omitted when the source has no enable concept. |
| `connected` | Live connection state only for channel sources. |
| `platform_supported` | Whether the current build/platform can run the mapped implementation, when the source can establish this. |
| `reason` | Stable short state/reason such as `ready`, `disabled`, `missing_credentials`, `unsupported_platform`, `capability_only` or `not_implemented`. |

The envelope is `{ "schema_version": 1, "slots": [...] }`. No credential, environment variable value, local session path, adapter error body or package permission is returned. Unknown filters return an empty list or a normal validated-parameter error; they never silently widen the response.

## 4. State derivation rules

The implementation may calculate `reason` from the fields above, but the individual facts remain authoritative:

1. A channel with missing required credentials is implemented but not configured; it is not connected.
2. A configured but disabled channel is not connected. A disabled flag is not a failed adapter.
3. A channel is connected only when ChannelManager's actor snapshot reports connected.
4. iMessage reports unsupported platform off macOS. Other platform claims require source evidence.
5. A mapped AgentTool can be implemented/registered while `connected` is absent.
6. Gateway WebSocket transport is a control transport, not a generic WebSocket client adapter.
7. `email`, `android`, `github`, `git`, `database`, generic `http`, generic `websocket`, `voice`, `notifications` and `custom` remain unimplemented as adapter slots unless a concrete mapped owner is added and tested. Existing adjacent capabilities do not change this result.
8. Existing network channel methods remain authoritative. This catalog does not start, stop, install, configure, grant or remove anything.

## 5. Compatibility and ownership

- Keep `channels.status`, `channels.start`, `channels.stop` and `channels.logout` as the existing channel lifecycle API.
- Build channel slot views from one current config snapshot and one ChannelManager status snapshot; do not hold the settings or registry lock across unrelated I/O.
- Add the method to protocol parsing, dispatch, authorization classification, the canonical live-method list and docs.
- The CLI exposes `adapters slots list` and `--json` through existing gateway RPC. No new persistent TUI controls are required until there is a user mutation to perform.
- Do not add a second status cache. Derive the response per request so tool/config/channel status can’t drift from their owners.

## 6. Phase 3 acceptance and implementation record

1. Exact slot-ID equality test: 20 base identities plus `signal`, `imessage`, `bluebubbles`; no duplicates or accidental extra entries.
2. Exhaustive mapping test ties all seven network slots to `ChannelKind::ADAPTER_CHANNELS` and checks every descriptor has a known source class.
3. Configured/disabled/connected state test uses a real local Channel fixture and the live manager; response contains no canary secret or local secret path.
4. Unsupported metadata-only channel identity returns `implemented: false`, never an active state.
5. Tool slot registration is tested as a capability flag only; no external health is synthesized.
6. Real WebSocket integration test asserts exact method envelope, unauthenticated failure and field privacy.
7. Gateway RPC integration coverage plus a CLI renderer test verify independent states without optimistic success.
8. Existing config schema inventory and round-trip tests remain unchanged because this phase adds no config field or migration.
9. Full sequential format, workspace test, strict Clippy, build and docs gates pass; docs method count and slot identity list match code. Phase 2 evidence remains in `../../verification/verification-p2-channel-actor-2026-12-28.json`; Phase 3 evidence is `../../verification/verification-p3-slot-catalog-2026-12-28.json`.

## 7. Deferred

The read-only catalog does not expose mutable slot bindings, persistent lifecycle state or health probes. Package install/list/run and trust/grants are implemented; the Web and TUI expose truthful slot status, and the authenticated Gateway supports bounded one-shot package calls. Those calls do not mutate the catalog or create persistent connections. Slot binding and lifecycle integration remain open.

## 8. Implemented wire behavior

`adapters.slots.list` accepts only optional `source` and `id` string filters. It returns `{ "schema_version": 1, "slots": [...] }` in stable catalog order. Each descriptor includes `source_refs`, `implemented`, and `available`; only owners with an actual source of truth add `configured`, `enabled`, `connected`, or `platform_supported`. Channel `connected` values come from the actor snapshot, and channel config is sampled once per request. Agent tool availability reflects the tool policy and current media/browser config. Credentials, local session paths and channel diagnostics are never included. The method is authenticated and read-only, and is allowed while the same WebSocket is streaming an agent response.
