# WaseemOS Architecture

WaseemOS is a single-gateway Rust workspace with three operator clients: the CLI (`waseemos`), the native terminal UI (`waseemos-tui`), and the embedded browser workspace (`waseemos-web`). The Gateway (`waseemos-gateway`) owns authentication, HTTP/WebSocket RPC dispatch, agent orchestration, durable sessions, channel actors, cron scheduling, webhooks, the read-only adapter catalog, and the one-shot WASI invocation boundary. Subsystems retain typed contracts and independent persistence owners.

## 1. Runtime map

```mermaid
flowchart TB
  subgraph Clients["Operator & external clients"]
    CLI["CLI (waseemos)"]
    TUI["Terminal UI (ratatui)"]
    WEB["Embedded Web UI"]
    MSG["Messaging platforms (7 wired)"]
    HOOK["HMAC webhooks"]
  end

  subgraph Gateway["Authenticated Gateway (waseemos-gateway)"]
    HTTP["HTTP & WebSocket API (/api/*, /ws, /webhook/*)"]
    AUTH["Auth, Origin & Host checks"]
    RUN["Agent runtime (per-session + global gates)"]
    SESSION["Session store (atomic JSON + quarantine)"]
    CHANNELS["ChannelManager (1 actor per channel)"]
    CRON["CronService (SQLite scheduler)"]
    SLOTS["Read-only adapter catalog (23 slots)"]
    TRUST["TrustStore (SQLite keys/approvals/grants)"]
    PKG["PackageStore (digest-addressed)"]
    WASM["WasmHost (one-shot WASI Preview 1)"]
  end

  subgraph Capabilities["Typed runtime capabilities"]
    PROVIDERS["AiProvider factory (7 native protocols + presets)"]
    TOOLS["ToolRegistry (workspace scope + policy + approvals)"]
    BROWSER["BrowserManager (isolated CDP)"]
    MEDIA["Media pipeline (FFmpeg / Whisper)"]
    MEMORY["Tantivy BM25 memory"]
    SKILLS["Adaptive SKILL.md loader + plugins"]
  end

  DATA[("WASEEMOS_HOME\nconfig, sessions, cron.db, webhooks.db, trust.db, logs")]

  CLI --> AUTH
  TUI --> AUTH
  WEB --> AUTH
  HOOK --> HTTP
  MSG <--> CHANNELS
  AUTH --> HTTP
  HTTP --> RUN
  HTTP --> CHANNELS
  HTTP --> CRON
  HTTP --> SLOTS
  HTTP --> PKG
  HTTP --> WASM
  CRON --> RUN
  CHANNELS --> RUN
  RUN --> SESSION
  RUN --> PROVIDERS
  RUN --> TOOLS
  RUN --> SKILLS
  TOOLS --> BROWSER
  TOOLS --> MEDIA
  TOOLS --> MEMORY
  PKG --> TRUST
  WASM --> TRUST
  SESSION --> DATA
  CRON --> DATA
  HTTP --> DATA
  TRUST --> DATA
  WASM -. "bounded JSON stdin/stdout only" .-> HTTP
```

The dashed WASI edge marks a hard request/response boundary. Guest modules receive no Gateway handle, network socket, preopened host directory, inherited environment, or credentials. `adapters.packages.run` executes one bounded call; it does not register a persistent adapter or alter slot connectivity state.

## 2. Agent execution & cooperative abort

```mermaid
sequenceDiagram
  autonumber
  participant C as Client (/ws or /api/chat)
  participant G as GatewayState
  participant S as SessionStore
  participant R as AgentRunner
  participant P as AiProvider
  participant T as ToolRegistry
  participant O as Operator (approvals)

  C->>G: agent.send / POST /api/chat (authenticated)
  G->>G: Validate input, acquire per-session run_gate
  G->>G: Acquire global semaphore (max_concurrent_runs)
  G->>S: Persist user turn (is_processing = true)
  G->>R: Assemble AGENTS.md, relevant SKILL.md & ToolRegistry
  loop Up to agent.max_rounds
    R->>P: Stream request (compacted whole turns)
    P-->>C: agent.thinking / agent.delta / agent.context
    opt Tool call requested
      R->>T: Check ToolPolicy & access scope
      opt exec / process start with exec_approval_required
        T->>O: Broadcast exec.approval.requested
        O-->>T: exec.approvals.resolve (allow / deny / expire / cancel)
      end
      T-->>R: Real ToolResult (stdout/stderr bounded)
      R->>S: Atomic checkpoint after tool turn
    end
  end
  alt Completed cleanly
    R->>S: Persist final turn (is_processing = false)
    G-->>C: ok:true {session_id}
  else Aborted, disconnected, timed out, or shutdown
    G->>S: Finalize partial turn (interrupted = true) & close orphaned tool_use
    G-->>C: AGENT_FAILED / aborted
  end
```

Key invariants:
- The session mutex is never held across model I/O; `sessions.history` and `sessions.list` stay responsive during active runs.
- Per-session `run_gate` is acquired **before** the global `max_concurrent_runs` semaphore so queued same-session turns never starve other sessions.
- Streamed text checkpoints flush on a throttled 250 ms interval and after every completed tool call via atomic temp-file rename (`save_blocking_at`).
- Dropping the outer run future finalizes `interrupted: true` and synthesizes error `tool_result` blocks for orphaned `tool_use` entries (`close_orphaned_tool_calls`).

## 3. Channel actor lifecycle & stop/send order

`ChannelManager` (`waseemos-channels/src/manager.rs`) maintains a short-lived registry map lock; async network I/O never runs under the registry lock.

```mermaid
flowchart LR
  START["Start command"] --> SPAWN["Single channel actor\n(mailbox cap: 16)"]
  SPAWN --> CONFIRM{"Adapter connected?"}
  CONFIRM -- "no / timeout / err" --> CLEAN["Cleanup stop()\nadmission stays closed"]
  CONFIRM -- "yes" --> OPEN["Open admission\n(64 MiB shared outbound budget)"]
  OPEN --> SEND["Queue outbound Send"]
  OPEN --> STOP["Stop command"]
  STOP --> CLOSE["1. Close admission immediately"]
  CLOSE --> DRAIN["2. Queue Stop behind\nalready-accepted sends"]
  DRAIN --> DISCONN["3. Disconnect adapter\n(keep actor for restart)"]
  DISCONN --> START
```

Invariants:
- Stopped or starting channels reject new sends immediately before calling the adapter.
- A slow send or stuck connect on one channel never blocks `start`/`stop`/`status` on any other channel.
- Mailbox saturation returns an explicit overload error without silently dropping accepted messages.
- `shutdown_all` joins actor tasks and removes registrations during graceful Gateway exit.

## 4. Adapter trust, package store & one-shot WASI host

```mermaid
flowchart LR
  SIGN["Offline Ed25519 approval\n(private key stays outside WaseemOS)"] --> TRUST["TrustStore (SQLite)\ntrusted_keys, approvals, grants, policy_revision"]
  PKGSRC["Package directory\nadapter.json + module.wasm"] --> INSTALL["PackageStore::install\nverify manifest, reject symlinks, stage & hash"]
  INSTALL --> STORE["Immutable store\n<WASEEMOS_HOME>/adapters/packages/<id>/<semver>/<sha256>/"]
  RPC["CLI or WS adapters.packages.run\n(4-call admission semaphore)"] --> LOOKUP["PackageStore::find_exact\nstrict id/semver, single digest, verify hash"]
  STORE --> LOOKUP
  LOOKUP --> AUTHZ["TrustStore::authorize\nexact digest, version, permission, expiry, policy_revision"]
  TRUST --> AUTHZ
  AUTHZ --> HOST["WasmHost::invoke_loaded\nWasmtime WASI Preview 1, FIFO cache (cap 8)"]
  HOST --> OUT["Bounded JSON response\n(no persistent state change)"]
```

Resource and capability bounds enforced by `WasmHost` (`crates/waseemos-adapters/src/wasm_host.rs`):
- Target restricted to `wasm32-wasip1`; non-WASI imports, `poll_oneoff`, and network imports fail closed.
- Fresh `Wasmtime` store per call with zero inherited env vars, CLI args, host files, sockets, or credentials.
- Default limits: `10,000,000` fuel, `64 MiB` linear memory, `16 MiB` module cap, `1 MiB` request/response caps, `1` memory, `16` tables, `10,000` table elements.
- `PackageStore::find_exact` inspects only `<id>/<semver>/`, rejects path traversal and symlinks, fails closed on multiple digest directories for the same version, and hands the already-verified `PackageArtifact` directly to `invoke_loaded` so package bytes are not scanned and hashed twice per call.
- `WasmHost` caches up to 8 compiled modules using FIFO eviction while still re-checking `TrustStore::authorize` atomically (single SQLite snapshot including `adapter_policy.revision`) on every invocation. On guest trap/failure, a control-character-sanitized stderr tail (up to 512 characters) is attached to the runtime error.

## 5. Persistence & state ownership

| Data domain | Owner and location | Consistency / locking contract |
| --- | --- | --- |
| Configuration & provider/channel settings | `waseemos-config`; JSON/JSON5 (`<WASEEMOS_HOME>/waseemos.json`) | Strict `deny_unknown_fields` schema; atomic writes; unknown keys fail explicitly. |
| Agent sessions | `GatewayState` session store (`<WASEEMOS_HOME>/sessions/`) | Hash-named versioned JSON, atomic rename, corruption quarantine (`sessions/quarantine/`). |
| Cron jobs & run history | `CronService` (`<WASEEMOS_HOME>/cron.db`) | SQLite WAL; single scheduler worker; `max_concurrent_jobs` semaphore; keeps newest 50 runs/job. |
| Webhook endpoints & replay nonces | `WebhookReceiver` (`<WASEEMOS_HOME>/webhooks.db`) | SQLite WAL (non-ephemeral endpoints + atomic primary-key nonce deduplication); ephemeral endpoints stay RAM-only. |
| Exec approval audit trail | `waseemos-infra` (`<WASEEMOS_HOME>/approvals-audit.jsonl`) | Pending approvals live in memory; every transition appends scrubbed JSONL after audit record creation. |
| Adapter trust & exact grants | `waseemos-adapters::TrustStore` (`<WASEEMOS_HOME>/adapters/trust.db`) | SQLite WAL (`synchronous = FULL`), foreign keys, monotonic `policy_revision`, no private signing keys. |
| Installed adapter packages | `waseemos-adapters::PackageStore` (`<WASEEMOS_HOME>/adapters/packages/`) | Immutable digest-addressed directories; verified on install, list, and exact invocation. |
| Adapter slot catalog | Static descriptors in `waseemos-gateway/src/adapter_slots.rs` | Read-only per-request projection across 23 stable slot IDs; no persisted slot bindings. |
| Full-text workspace memory | `waseemos-memory` (`<workspace>/.waseemos/memory`) | Tantivy BM25 index with synchronous commit + manual reader reload; keyword search only (no embeddings). |
| Diagnostics & logs | `waseemos-logging` (`<WASEEMOS_HOME>/logs`) | Daily rotating JSONL (7-file retention); `x-request-id` stamped on every HTTP response. |

## 6. Workspace crate map (18 crates)

| Crate | Primary responsibility |
| --- | --- |
| `waseemos-types` | Shared messages, sessions, `ChannelKind` (17 variants), model IDs, errors, and `ToolPolicy`. |
| `waseemos-config` | Strict JSON5 schema, validation, path/env resolution (`WASEEMOS_*` + legacy fallback), and secret file reads. |
| `waseemos-gateway` | HTTP/WS server, auth, protocol contract (`LIVE_METHODS`), sessions, agent runs, cron, webhooks, plugin manager, adapter catalog, and one-shot WASI RPC. |
| `waseemos-agent` | Agent loop, `ToolRegistry`, coding/desktop/browser/sandbox/media/memory tools, `AGENTS.md` loader, adaptive skill engine, and token-budget compaction. |
| `waseemos-providers` | Native streaming adapters (Anthropic, OpenAI Chat/Responses, Gemini, Ollama), AWS Bedrock CLI, official Codex CLI, and provider factory. |
| `waseemos-channels` | 7 wired channel adapters (Telegram, WhatsApp, Discord, Slack, Signal, iMessage, BlueBubbles) and actor-owned `ChannelManager`. |
| `waseemos-adapters` | Manifest/path validation, Ed25519 approval verification, `TrustStore`, immutable `PackageStore`, and restricted `WasmHost`. |
| `waseemos-tui` | Native `ratatui` operator console communicating with Gateway RPC (`F1`–`F12`, mouse + keyboard). |
| `waseemos-web` | Embedded HTML/CSS/JS SPA and opt-in loopback-only `CanvasHost`. Static assets use an explicit 27-entry allowlist checked against source. |
| `waseemos-browser` | Isolated Chromium/Edge DevTools (CDP) session manager with TLS verification and URL scheme enforcement. |
| `waseemos-media` | FFmpeg/ffprobe audio/video pipeline, hosted/local Whisper transcription, and image helpers. |
| `waseemos-memory` | Tantivy BM25 keyword memory index with provenance and deduplication. |
| `waseemos-skills` | `SKILL.md` frontmatter parser, dependency validator, relevance scorer, and file cache (64 KiB cap). |
| `waseemos-infra` | In-memory exec approvals + JSONL audit, device pairing, exclusive Gateway lock, and OS URL opening. |
| `waseemos-logging` | Structured stderr and rotating JSONL diagnostics. |
| `waseemos-utils` | Shared credential redaction and secret scrubbing (error strings, logs, config snapshots). |
| `waseemos-cli` | `waseemos` binary entrypoint, subcommands, first-launch profile, `doctor`, and TUI launcher. |
| `waseemos-ui-acceptance` | Explicit opt-in browser/UI acceptance tooling. |

Dependency direction flows inward toward `waseemos-types`/`waseemos-config` and domain crates. Clients (`waseemos-cli`, `waseemos-tui`, `waseemos-web`) never own authoritative runtime state or grant adapter permissions directly.

## 7. Build patches & security boundaries

- **Vendored dependency patch:** `Cargo.toml` patches `proc-macro-error2` (`2.0.1`, pulled in by `teloxide → aquamarine`) via `vendor/proc-macro-error2` to export `pub extern crate proc_macro;` and eliminate the Rust 1.99 future-incompatibility error until upstream ships a fixed release.
- **Auth & transport:** Non-loopback binds refuse to start without token/password auth. `/api/chat` authenticates **before** reading body bytes (`AuthedChatRequest`). `/ws` checks `Origin` == `Host` for browser clients and rejects `Origin` upgrades when `gateway.web_ui` is disabled. All authenticated sockets currently share `operator.admin` scope.
- **Host vs sandbox execution:** Workspace-scoped file tools canonicalize under `agents.defaults.workspace`. Native `exec` and `process` retain the gateway user's OS permissions (with process-tree cleanup guards on timeout/stop/drop). `sandbox_exec` provides opt-in Docker isolation (no network, read-only root, workspace-only mount, local image required).
- **WASI isolation limits:** Fuel, memory, table, and I/O limits do not substitute for OS-level isolation against same-user compromise or runtime vulnerabilities. WaseemOS never stores approval signing private keys.
- **Explicitly unimplemented:** Mutable adapter slot bindings, persistent adapter start/stop lifecycle, credential/network/service capability brokers, adapter lifecycle journal/recovery, upgrade rollback, vector semantic memory, consumer Antigravity login wrapping, and signed auto-updater.
- **Verification discipline:** Compile and unit checks prove code correctness only. Hosted CI (`.github/workflows`) additionally runs the tests on Windows and Ubuntu, a RustSec audit, a reproducible-release hash comparison, the container build with its smoke test, and Trivy/Gitleaks scans; the macOS runner is subject to GitHub availability. Docker runtime, live model quality, and live channel delivery still require their own target-environment evidence in [verification/](verification/).

Related docs: [README.md](README.md) · [WORK.md](WORK.md) · [docs/operations.md](docs/operations.md) · [docs/providers.md](docs/providers.md) · [docs/plugins.md](docs/plugins.md) · [docs/adapters/README.md](docs/adapters/README.md) · [docs/ui-design-system.md](docs/ui-design-system.md).
