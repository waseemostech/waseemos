# Complete WaseemOS Adapter Upgrade Map

**Status:** Repository map rechecked on 2026-12-29; channel actors, the read-only slot catalog, durable trust, immutable package storage and one-shot WASI execution have local evidence. Persistent package lifecycle remains proposed.

**Snapshot:** WaseemOS workspace at branch `main`; working tree includes changes after HEAD `aebe08c`, 2026-12-29.

## 1. What we are building and why

The target is a safe runtime integration ecosystem. A user or agent should eventually be able to discover an integration, validate its identity and compatibility, obtain scoped authorization, activate it without gateway restart, observe real health/errors, and update or roll back without disrupting unrelated sessions.

The first milestone is a correct boundary over the existing WaseemOS integrations, not 23 separately generated adapters. Existing channels, model providers, agent tools and skill packs have different contracts and must remain typed. A shared catalog may coordinate identity/status, but must not claim that every kind is one executable adapter.

The Spark v2 export describes a separate reference crate. It is not present in this workspace. Its claimed implementations and tests are design input only.

## 2. Current runtime flows

### Channel lifecycle

Gateway startup reads current channel config, constructs enabled adapters, registers them in ChannelManager, then starts them. Runtime channels.start uses the same builder/manager and persists enabled state only after a successful start. channels.stop stops the registered channel and persists disabled state. The channel entry remains registered for restart.

Relevant source: gateway/server.rs; gateway/runtime.rs: GatewayState::build_channel/start_channels/start_channel/stop_channel; channels/manager.rs; gateway/settings.rs.

Current behavior: each registered channel is owned by a bounded-mailbox actor. Send admission opens only after confirmed connection; stop closes admission before the stop marker, drains previously accepted sends, then retains the actor for restart. The mailbox holds 16 commands and outbound commands share a 64 MiB budget. Status is the last actor-published snapshot and can lag while channel I/O is active. See `16_PHASE_1_CHANNEL_HOST_CONTRACT.md` for timeouts and verified limits.

### Agent run and provider

GatewayState.run_text resolves the model, creates an AiProvider through create_provider, clones/configures the tool registry, loads workspace skills, merges enabled plugin skills, selects skills for the task and constructs AgentRunner. The provider is created per run; selected skills are a run-scoped snapshot.

Relevant source: gateway/runtime.rs: GatewayState::run_text; providers/factory.rs; providers/provider.rs; agent/runner.rs; agent/skills.rs.

### Plugin skill update

The Web UI uses plugins.* RPC. PluginManager validates/copies or updates a skill pack. New agent runs read enabled plugin skills and merge them into their skill manager. The currently running task does not switch its selected skill snapshot automatically.

Relevant source: web/assets/features/plugins.js; gateway/protocol.rs; gateway/control.rs; gateway/plugins.rs; gateway/runtime.rs; agent/skills.rs.

Plugin packs contain skill instructions. They do not install executable adapter code or grant new tools/permissions.

### Future adapter request

A future Gateway lifecycle RPC should resolve a slot and installed package, validate policy and grants, call the matching typed host, and report active only after host start plus health evidence. The authenticated `adapters.packages.run` RPC is implemented for one-shot WASI calls, and trust/package CLI operations are available. Mutable slot bindings, persistent lifecycle state, service capability APIs and UI controls remain proposed work.

## 3. Current code map

| Files and symbols | Current responsibility | Upgrade boundary / restriction |
|---|---|---|
| crates/waseemos-gateway/src/server.rs | Gateway HTTP/WebSocket lifecycle; starts and stops channels. | Later startup/recovery wiring; not an adapter health supervisor. |
| crates/waseemos-gateway/src/runtime.rs: GatewayState::new, build_channel, start_channels, start_channel, stop_channel, run_text | Runtime composition, channel lifecycle, provider creation and per-run agent assembly. | Composition point for typed bridges; does not prove one universal lifecycle. |
| crates/waseemos-gateway/src/protocol.rs and ws_handler.rs | Typed RPC method names, authorization class, WebSocket dispatch and notifications. | Authenticated `adapters.slots.list` and `adapters.packages.run` exist; mutable binding/start/stop and capability APIs remain deferred. |
| crates/waseemos-gateway/src/control.rs | Provider/plugin/auth/status control operations. | Future narrow adapter control entry point; no package trust here today. |
| crates/waseemos-gateway/src/plugins.rs: PluginManager | Skill-pack install, update, enable/disable, remove and load. | Keep distinct from executable adapter packages. |
| crates/waseemos-gateway/src/settings.rs | Runtime config snapshots and persistence. | Existing config owner; not a general migration framework. |
| crates/waseemos-gateway/src/auth.rs and login.rs | Gateway auth and Codex login. | Gateway/provider auth only; not arbitrary browser OAuth or adapter secret vault. |
| crates/waseemos-gateway/src/cron_scheduler.rs | Persisted jobs and run history. | Existing job scheduler; not adapter health supervision. |
| crates/waseemos-gateway/src/broadcast.rs and observability.rs | Authenticated event fan-out and gateway diagnostics. | Possible future event delivery; not durable journal/audit. |
| crates/waseemos-gateway/src/webhook.rs and webhook_store.rs | Webhook verification/delivery and SQLite store. | GitHub webhook support is not a general GitHub API adapter. |
| crates/waseemos-channels/src/lib.rs: Channel | Messaging adapter contract: start/send/stop/kind/connected/diagnostics. | First candidate host; keep channel semantics typed. |
| crates/waseemos-channels/src/manager.rs: ChannelManager | Registered actor handles, bounded mailboxes, send admission, payload budget and status snapshots. | Keep typed API; finish uncovered Phase 2 failure/concurrency cases before calling the host contract complete. |
| crates/waseemos-channels/src/{telegram,whatsapp,discord,slack,signal,imessage,bluebubbles}.rs | Seven real network channel implementations. | Any final catalog must account for all seven. |
| crates/waseemos-types/src/channel.rs: ChannelKind | Seventeen wire identities; only seven are network-backed in this build. | Enum membership is not implementation evidence. |
| crates/waseemos-providers/src/provider.rs and factory.rs | Streaming AiProvider trait and model/provider factory for OpenAI, Anthropic, Google, Ollama, Bedrock, Codex and compatible providers. | Separate provider host if approved; not channel lifecycle or plugin install. |
| crates/waseemos-agent/src/tools/mod.rs: AgentTool, ToolRegistry | Tool contract, registration, policy and execution routing. Built-ins are assembled in the registry. | Existing capability boundary; not a dynamic external adapter manager. |
| crates/waseemos-agent/src/tools/{browser,files,process,process_tree,bash,sandbox,desktop,media,memory,read,plan,skills}.rs | Existing browser, file, process, Docker sandbox, Windows desktop, media, memory and workflow tools. | Map overlapping proposed slots here before adding another implementation. |
| crates/waseemos-agent/src/skills.rs and crates/waseemos-skills/src/lib.rs | Skill file loading, validation, dependency resolution, ranking and run selection. | Current loader supports run assembly; not signed immutable adapter skill registry. |
| crates/waseemos-agent/src/sandbox.rs | Docker command sandbox with no network, read-only root and bounded resources/output. | Not a Rust Build Worker API, general AdapterHost or WASM component runtime. |
| crates/waseemos-config/src/{schema,io,validation,secrets}.rs | JSON/JSON5 config, validation, environment overrides and mounted gateway-token helper. | Existing config/secret inputs; no adapter credential vault contract found. |
| crates/waseemos-infra/src/exec_approvals.rs | Process/command approval and audit. | Not package signature approval or capability grants. |
| crates/waseemos-web/assets/features/{plugins,providers,adapters}.js, core/rpc.js, app.js and crates/waseemos-web/src/assets.rs | Browser RPC client, plugin/provider controls, read-only adapter catalog and bundled asset allowlist. | Adapter page reports slot facts only; it does not bind, start or authorize packages. |
| crates/waseemos-tui/src/{actions,pages/providers,pages/adapters}.rs and crates/waseemos-cli/src/main.rs | Existing terminal controls, read-only adapter slot catalog and package/trust CLI commands. | Keep clients thin and consistent with gateway RPC; package calls remain one-shot. |
| crates/waseemos-gateway/tests/{channels_lifecycle,plugins_rpc,control_service,auth_rpc}.rs and channel/provider/agent tests | Current subsystem test locations. | Add adapter conformance at owning boundaries; these are not tests of the absent reference crate. |

## 4. Mapping the proposed slot catalog

See 09_STARTUP_ADAPTER_SLOTS.md for all 20 Spark base slots plus the three WaseemOS-specific channel slots. Key decisions:

- Browser, filesystem, terminal, Windows desktop and media overlap existing AgentTool capabilities. Do not duplicate them automatically.
- Telegram, WhatsApp, Discord and Slack are existing Channel hosts.
- Signal, iMessage and BlueBubbles are also real channel hosts and receive separate WaseemOS-specific slot records in addition to Spark's 20 base slots.
- Email, Android, general GitHub API, generic database, HTTP client, WebSocket client, voice output, standalone vision and OS notifications are not evidenced as equivalent user-callable adapters here.
- GitHub webhook signing and Git-based skill-pack install do not establish a general GitHub integration.
- A gateway WebSocket transport does not establish a user-callable WebSocket adapter.

## 5. Module and file responsibilities

The `waseemos-adapters` crate owns strict manifest validation, package digests and approval verification in `src/lib.rs`; `src/store.rs` persists trust keys, revocations, policy revision, approvals and grants; `src/package_store.rs` installs immutable approved bytes; `src/wasm_host.rs` runs a one-shot restricted WASI Preview 1 command. Gateway lifecycle/call routing, network/service capability bridges and mutable slot bindings remain absent.

| Candidate responsibility | Candidate file boundary | Owns | Depends on / calls |
|---|---|---|---|
| Manifest and compatibility | `crates/waseemos-adapters/src/lib.rs` (initial primitive) | Stable ID/version/API/target/entrypoint and sorted capability/permission validation. | Resource limits and runtime compatibility remain future host checks. |
| Slot catalog | New slot module plus persistence adapter | Slot ID, flags, binding, truthful state and remediation. | Existing typed host bridges. |
| Lifecycle coordinator | New lifecycle module | Per-adapter operation lock, transition validation, active handle and in-flight state. | A narrow host trait; no gateway map lock during host I/O. |
| Package store | `crates/waseemos-adapters/src/package_store.rs` | Immutable ID/version/digest bytes, staged installation, integrity listing. | Manifest validation and `store::TrustStore` approval verification. |
| WASI host | `crates/waseemos-adapters/src/wasm_host.rs` | One-shot WASI Preview 1 invocation with exact-permission recheck, fuel/memory/I/O limits and no inherited host resources. | Wasmtime and `store::TrustStore`; no network/service host calls. |
| Policy/trust/grants | `crates/waseemos-adapters/src/lib.rs`, `src/store.rs`; CLI and Gateway one-shot host | Signed approval verification, persistent key/revocation/grant state, policy revision and exact-version permission checks on every package call. | Credential broker, mutable slot binding and persistent lifecycle authorization remain open. |
| Journal/audit/events | New journal/audit/events modules | Write-ahead transitions, recovery facts, redacted audit and event IDs. | Chosen durable store and gateway broadcast. |
| Build worker | Separate restricted worker boundary | Workspace IDs, allowlisted Cargo operations, bounded reports and cleanup. | Toolchain/process isolation; never Core signing keys. |
| Existing-host bridge | Gateway adapter bridge module or a small bridge crate | Translates adapter operations into channel/provider/tool-specific calls. | Existing ChannelManager, provider factory and ToolRegistry. |
| RPC/UI | protocol.rs, control.rs, ws_handler.rs; then Web/TUI/CLI clients | Authenticated methods, structured errors, status and remediation. | Backend contract first; no UI-only fake state. |

Do not create every candidate file at once. First approve the public contract and dependency direction. A dedicated adapter crate should depend on the shared types and generic host boundary, not on Gateway; concrete gateway integrations can implement that boundary. Whether channels/providers/tools belong in the catalog or remain separate is still an ADR decision.

## 6. Candidate source tree for the implementation

This is the target layout, not the exact current tree. Existing `lib.rs`, `store.rs` and `package_store.rs` provide trust and immutable package storage. Phase 1 ratified the channel host; mutable bindings, lifecycle, execution and other responsibilities remain gated by Phases 5–6.

    crates/waseemos-adapters/
      Cargo.toml
      src/
        lib.rs                 # strict package identity and signature primitives
        store.rs               # implemented durable trust/approval/grant store
        package_store.rs       # implemented immutable package storage
        error.rs
        manifest.rs
        capability.rs
        policy.rs
        trust.rs
        package.rs
        slot.rs
        state.rs
        host.rs
        lifecycle.rs
        journal.rs
        audit.rs
        events.rs
      tests/
        manifest.rs
        lifecycle.rs
        trust.rs
        recovery.rs
        conformance.rs

    crates/waseemos-build-worker/
      Cargo.toml
      src/
        lib.rs
        workspace.rs
        operations.rs
        process.rs
        report.rs
      tests/
        containment.rs
        timeout.rs
        redaction.rs

    crates/waseemos-gateway/src/
      adapter_hosts.rs       # typed bridges to existing WaseemOS owners
      adapter_control.rs     # authenticated orchestration, not a second host
      protocol.rs            # adapters.* wire types/methods
      ws_handler.rs          # route and publish adapter events
      settings.rs            # only config-backed settings; runtime state needs a chosen owner

    crates/waseemos-web/assets/features/
      adapters.js            # after RPC contract and backend tests exist
    crates/waseemos-tui/src/pages/
      adapters.rs            # after RPC contract and backend tests exist
    crates/waseemos-cli/src/
      adapter_commands.rs    # after command UX and RPC contract are specified

### File responsibilities

| Proposed file | Must contain | Must not contain |
|---|---|---|
| adapters/src/lib.rs | Stable public exports and crate-level invariants. | Gateway startup, UI state or secrets. |
| error.rs | Stable machine error codes plus safe operator message/remediation. | Secret values or ambiguous success fallback. |
| manifest.rs | Strict parsing, schema/API version, IDs, targets, entrypoint and resource limits. | Arbitrary filesystem reads outside a staging root. |
| capability.rs | Canonical permission names and scope matching. | User approval policy or secret payloads. |
| policy.rs | Default-deny decision order, policy revision and risk explanation. | Silent auto-approval for sensitive permissions. |
| trust.rs | Trusted key IDs, signature verification, revocation and signed approval record. | Signing private key exposure to agent or build worker. |
| package.rs | Stage, digest, verify, install immutable versions and guarded uninstall. | Mutable live package bytes or unchecked path join. |
| slot.rs | Default slot descriptors, state projection, binding and remediation. | Claiming active from directory/credential presence. |
| state.rs | Legal transition table and transient/failure classification. | Persistence I/O or host startup side effects. |
| host.rs | Narrow async host contract and capability-scoped call context. | Concrete GatewayState dependency. |
| lifecycle.rs | Serialize per-adapter operations, call host, health check, drain and swap. | Holding catalog map locks across host I/O. |
| journal.rs | Sequence-checked write-ahead transition records and recovery report. | Secrets or silent recovery from corrupt data. |
| audit.rs | Redacted append/read interface with actor/action/result/correlation. | Raw credential or payload logging. |
| events.rs | Typed lifecycle and call/build/grant events. | Treating event delivery as durable state. |
| build-worker/src/workspace.rs | Validated workspace IDs, path containment, create/write/cleanup. | Arbitrary absolute write paths. |
| build-worker/src/operations.rs | Fixed toolchain/check/test/build operation set and target validation. | General shell command passthrough. |
| build-worker/src/process.rs | Environment allowlist, timeout, child cleanup, output bound and no-network policy. | Gateway environment or signer key. |
| build-worker/src/report.rs | Structured exit status, timings, redacted output and source/artifact digest. | Fabricated success or unbounded output. |
| gateway/adapter_hosts.rs | Host adapters that delegate to current ChannelManager/provider factory/ToolRegistry. | Duplicating their registries or changing their API silently. |
| gateway/adapter_control.rs | Validate caller authorization, coordinate manager/slot state and return structured status. | UI-specific state or cryptographic private keys. |
| UI/CLI adapter files | Render server state, remediation and approval requests. | Locally inventing connection/health state or bypassing backend policy. |

### Dependency direction

Recommended candidate: waseemos-adapters depends on shared types and a generic host contract only. Gateway owns concrete bridges and depends on adapter core plus existing integration crates. The build worker is a separate capability boundary and never depends on Gateway internals. This avoids a dependency cycle and keeps package/lifecycle logic testable without a running gateway.

This placement remains an ADR gate. If adapter core must depend on concrete Channel, AiProvider or AgentTool types, re-evaluate the workspace graph before adding crates; do not copy the reference module tree mechanically.

## 7. State and data ownership

Keep five concepts separate:

1. **Slot:** stable identity and user configuration; may be empty.
2. **Package:** immutable validated ID/version/artifact/digest; may be installed but disabled.
3. **Runtime:** actual start, health, in-flight calls, stop and last error.
4. **Grant:** permission scope bound to one exact package version, with expiry/revocation.
5. **Skill:** instruction content selected for an agent run; not executable package/runtime state.

The Spark reference's fourteen slot states and adapter states are proposed. Current ChannelManager primarily has a retained entry plus is_connected; it has no persisted universal state machine.

Existing persistence: config is JSON/JSON5 with atomic writes; cron and webhook services have SQLite stores; sessions have their own store. No shared adapter migration owner was found. Decide schema/versioning and storage before implementing slots, grants, journal or package records.

Proposed records and invariants are in 10_API_AND_DATA_CONTRACTS.md. Do not copy the reference file layout into production without choosing the store, migration and retention owners.

## 8. Required behavior and failure map

| Situation | Required behavior |
|---|---|
| Missing optional adapter/credentials | Gateway stays available; state is not active; show actionable remediation. |
| Invalid manifest, unsupported version/platform or path escape | Reject before code execution and return stable structured error. |
| Toolchain missing or build/test fails | Report the actual failure; do not create approval or activation success. |
| Digest, signature, key or grant mismatch | Fail closed; never broaden permissions implicitly. |
| Start/health check fails | Keep previous healthy version if present; persist the real failure. |
| Stop, timeout or host crash | Prevent new dispatch, report drained/forced truthfully and recover transient state. |
| Skill changes during a run | New run can discover changed files; current run keeps its selected snapshot unless a safe refresh contract is designed. |
| Slot exists or directory is present | Do not infer installed, credentialed, connected or healthy. |

## 9. Explicit non-goals for the first implementation

- Generate 23 independent adapters before a shared host contract exists.
- Treat a skill as a compiler, tool, permission or executable sandbox.
- Use unrestricted shell forwarding as the build-worker API.
- Load untrusted generated native libraries inside Gateway.
- Auto-sign or auto-grant sensitive integrations.
- Reuse a user's signed-in browser profile as implicit OAuth consent.
- Claim Android/Linux/macOS support without target-specific CI.
- Rewrite working ChannelManager, provider factory, ToolRegistry or plugin loader to make them look uniform.
