# 9. Startup Adapter Slot Catalog

> **Status:** The 23 slot identities are design inputs for the read-only Phase 3 catalog contract in `17_PHASE_3_SLOT_CATALOG_CONTRACT.md`; this table is not a list of implemented adapters. The repository mapping marks existing tools/channels and missing capabilities individually.

These are proposed default catalog identities. A descriptor may be listed without an implementation. Channel and tool activation remains owned by their existing subsystems; no package lifecycle is implied.

Spark v2 provides the 20 base entries below. WaseemOS has three additional real network channel kinds (`signal`, `imessage`, `bluebubbles`) that the base list omits. The WaseemOS read-only catalog keeps all 20 base entries and adds these three channel entries, for 23 identities. Catalog descriptors are implemented; entries do not imply a separate adapter package or a running integration.

| # | Slot ID | Purpose | Typical capability |
|---:|---|---|---|
| 1 | `browser` | Browser automation and page interaction | browser.tabs.read/control |
| 2 | `telegram` | Telegram messaging | messaging.telegram |
| 3 | `whatsapp` | WhatsApp integration | messaging.whatsapp |
| 4 | `discord` | Discord integration | messaging.discord |
| 5 | `slack` | Slack integration | messaging.slack |
| 6 | `email` | Email provider integration | email.read/send |
| 7 | `filesystem` | Workspace file operations | filesystem.scoped |
| 8 | `terminal` | Restricted command execution | process.approved |
| 9 | `windows` | Windows desktop/system operations | desktop.windows |
| 10 | `android` | Android device/app operations | device.android |
| 11 | `github` | GitHub repositories/issues/PRs | github.scoped |
| 12 | `git` | Local version-control operations | git.workspace |
| 13 | `database` | Database access | database.scoped |
| 14 | `http` | HTTP API client | network.http.scoped |
| 15 | `websocket` | WebSocket client | network.websocket.scoped |
| 16 | `media` | Audio/video/media workflows | media.scoped |
| 17 | `voice` | Speech input/output | voice.scoped |
| 18 | `vision` | Image/video understanding input | vision.scoped |
| 19 | `notifications` | OS/app notifications | notifications.send |
| 20 | `custom` | User-defined adapter slot | explicitly granted capabilities |

## Slot state values

- `registered_empty`
- `installed_disabled`
- `needs_credentials`
- `needs_permission`
- `missing_dependency`
- `unsupported_platform`
- `validating`
- `ready`
- `starting`
- `active`
- `unhealthy`
- `stopping`
- `stopped`
- `failed`

## Startup policy

- Create or load slot records idempotently.
- Never overwrite user config with defaults.
- Never generate credentials.
- Never mark an adapter active merely because a directory exists.
- Do not block Core startup on optional external integrations.
- Show clear status and remediation details.
- Allow runtime installation into an existing slot or creation of a custom slot.
## Mapping these proposals to current WaseemOS

| Proposed slot | Current repository mapping | Planning decision |
|---|---|---|
| browser | Existing AgentTool named browser, backed by BrowserManager; isolated browser session, does not reuse the user's signed-in profile. | Keep as a tool capability unless a separate browser adapter use case is defined. |
| telegram | Existing network Channel implementation. | Bridge to ChannelManager; do not create a second Telegram runtime. |
| whatsapp | Existing network Channel implementation. | Bridge to ChannelManager; do not create a second WhatsApp runtime. |
| discord | Existing network Channel implementation. | Bridge to ChannelManager; do not create a second Discord runtime. |
| slack | Existing network Channel implementation. | Bridge to ChannelManager; do not create a second Slack runtime. |
| email | No dedicated email channel/provider integration found. | New host only after provider, identity and send/read permission scope are specified. |
| filesystem | Existing AgentTool read/write/edit/search with workspace policy. | Keep the tool boundary; do not expose an unrestricted filesystem adapter by default. |
| terminal | Existing bash/process tools and Docker-backed sandbox_exec. Workspace mode is not an OS sandbox. | Treat host command and Docker sandbox as separate capabilities; do not call them a package Build Worker. |
| windows | Existing desktop AgentTool compiled only on Windows. | Reuse its policy and lifecycle; report unsupported targets truthfully. |
| android | No Android adapter host or Android control tool found in the workspace. | New capability; defer until product scope and Android runtime are selected. |
| github | GitHub webhook signature preset and Git-based plugin source exist; neither is a general GitHub API adapter for issues/PRs. | Do not mark GitHub slot connected from webhook or clone support. |
| git | Git is used to install/update skill packs; no dedicated user-facing Git adapter found. | Keep plugin source management distinct from workspace Git operations. |
| database | Gateway cron/webhook stores use SQLite; these are internal stores, not a general database connector. | New scoped connector only with explicit database/network permissions. |
| http | HTTP clients exist inside providers/channels and gateway endpoints; no generic agent HTTP tool found. | Do not equate internal HTTP use with a user-callable adapter. |
| websocket | Gateway WebSocket is the authenticated control transport. | Transport is not a generic WebSocket integration slot. |
| media | Existing audio, video and transcribe tools are feature-gated/configured. | Reuse existing tools; do not duplicate media pipelines as adapters. |
| voice | Transcribe tool covers configured speech-to-text paths; no general voice input/output adapter found. | Define speech input, synthesis and device permissions separately before adding a host. |
| vision | Image input/media components exist, but no standalone vision adapter contract found. | Keep model/image input separate from a packaged adapter until a concrete workflow needs one. |
| notifications | Approval/broadcast events exist; no general OS notification AgentTool found. | Do not infer notification capability from gateway event delivery. |
| custom | No persisted custom slot registry found. | Add only after slot identity, validation and authorization contracts are settled. |

## WaseemOS-specific channel slots

| # | Slot ID | Current implementation | Planning decision |
|---:|---|---|---|
| 21 | `signal` | Existing `Channel` implementation; depends on configured Signal CLI/runtime. | Keep visible as a distinct channel slot; missing CLI/config is an unavailable state, not active. |
| 22 | `imessage` | Existing `Channel` implementation with macOS-specific runtime requirements. | Keep visible; Windows/Linux must report unsupported platform where appropriate. |
| 23 | `bluebubbles` | Existing `Channel` implementation backed by a BlueBubbles server. | Keep visible as a distinct channel slot and preserve the existing server/credential path. |

All seven current network channel kinds remain reachable through existing `channels.*` RPC and UI while the new slot catalog is introduced. The new catalog must not silently replace or hide current channel controls.
