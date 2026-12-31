# WaseemOS

<p align="center"><img src="crates/waseemos-web/assets/logo.svg" alt="WaseemOS" width="360"></p>

<p align="center"><strong>Self-hosted personal AI assistant and automation gateway in one Rust binary.</strong></p>

**WaseemOS** connects the models you choose — Anthropic, OpenAI, Gemini, Ollama, AWS Bedrock or the official Codex CLI — to your files, terminal, browser and messaging apps through a single authenticated local gateway. It ships with a terminal UI and an embedded web UI, keeps sessions, schedules and webhooks on your own machine, and runs natively on Windows, Linux and macOS or as a hardened container.

<p align="center">
  <img src="https://img.shields.io/badge/Rust-1.99.1-DEA584?logo=rust&logoColor=white" alt="Rust 1.99.1">
  <img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20Linux%20%7C%20macOS-4C8EBF" alt="Windows, Linux, macOS">
  <img src="https://img.shields.io/badge/License-Proprietary-D9534F" alt="License: Proprietary">
  <a href="https://github.com/waseemostech/waseemos/actions"><img src="https://img.shields.io/badge/CI-GitHub%20Actions-2088FF?logo=githubactions&logoColor=white" alt="CI: GitHub Actions"></a>
</p>

### At a glance

| Pillar | What actually runs in this workspace |
| --- | --- |
| **Two operator UIs, one gateway** | Native `ratatui` terminal UI and a zero-CDN embedded web UI share the same authenticated HTTP/WebSocket control plane (`57` live JSON-RPC methods, `28` fixed in-binary web assets). |
| **Multi-provider streaming agent** | Native adapters for Anthropic, OpenAI (Chat and Responses), Google Gemini and Ollama, plus AWS Bedrock CLI and official Codex CLI, 8 OpenAI-compatible presets, adaptive `SKILL.md` loading (64 KiB cap) and whole-turn token-budget compaction. |
| **Real host and sandboxed tools** | File, search, plan and memory tools (Tantivy BM25), isolated CDP Chromium/Edge, Windows desktop control, opt-in FFmpeg/Whisper media pipeline, process-tree-managed shell (`exec`/`process`) and opt-in Docker `sandbox_exec`. |
| **Automation and messaging** | SQLite-backed cron scheduler (`cron.db`), durable HMAC webhooks with replay protection (`webhooks.db`), pairing/allowlist routing and actor-owned adapters for WhatsApp, Telegram, Discord, Slack, Signal, iMessage and BlueBubbles. |
| **Trust-first adapter runtime** | Read-only 23-slot catalog (`adapters.slots.list`), SQLite Ed25519 trust store (no private keys stored), immutable digest-addressed package store and bounded one-shot WASI Preview 1 execution (`adapters.packages.run`). |
| **Hardened deployment** | Static `musl` Linux container on `gcr.io/distroless/static-debian13:debug-nonroot` (`65532:65532`, read-only root, dropped capabilities), native Windows/Linux/macOS builds, pinned Rust `1.99.1` with `wasm32-wasip1`. |

> **Status, stated plainly:** What is verified and how is recorded in [STATUS.md](STATUS.md), [WORK.md](WORK.md) and [verification/](verification/). Hosted CI runs format checks, tests, strict Clippy, a RustSec audit, a reproducible-release hash comparison, the container build with its smoke test, and Trivy/Gitleaks scans on every push. Live third-party model and channel accounts are not exercised by CI and are only claimed with recorded evidence.

## How WaseemOS works

### System architecture

```mermaid
flowchart LR
    subgraph Clients["Operator and integration clients"]
        direction TB
        TUI["Terminal UI<br/>(ratatui)"]
        WEB["Embedded Web UI<br/>(zero-CDN SPA)"]
        CLI["CLI<br/>(waseemos)"]
        MSG["Messaging channels<br/>WhatsApp · Telegram · Discord<br/>Slack · Signal · iMessage · BlueBubbles"]
        HOOK["HMAC webhooks"]
    end

    subgraph Gateway["WaseemOS gateway — one authenticated process"]
        direction TB
        API["HTTP and WebSocket API<br/>auth · Origin/Host checks · 57 RPC methods"]
        RUN["Agent runtime<br/>per-session gate · global run limit"]
        TOOLS["Tool registry<br/>policy · workspace scope · exec approvals"]
        CRON["Cron scheduler<br/>SQLite"]
        CHAN["Channel manager<br/>one actor per channel"]
        HOOKS["Webhook receiver<br/>HMAC · replay protection"]
        ADAPT["Adapter runtime<br/>slot catalog · trust store · package store · WASI host"]
    end

    subgraph Local["Local state (WASEEMOS_HOME)"]
        direction TB
        CFG["waseemos.json<br/>(JSON5)"]
        SESS["Sessions<br/>(atomic JSON)"]
        DB[("cron.db · webhooks.db<br/>trust.db")]
        LOGS["JSONL logs"]
    end

    subgraph External["External services and runtimes"]
        direction TB
        LLM["Model providers<br/>and local Ollama"]
        HOST["Host tools<br/>files · shell · browser · desktop · media"]
        DOCKER["Docker sandbox<br/>(opt-in)"]
    end

    TUI --> API
    WEB --> API
    CLI --> API
    HOOK --> HOOKS
    MSG <--> CHAN
    API --> RUN
    API --> CRON
    API --> CHAN
    API --> ADAPT
    CRON --> RUN
    CHAN --> RUN
    HOOKS --> RUN
    RUN --> TOOLS
    RUN --> LLM
    TOOLS --> HOST
    TOOLS --> DOCKER
    RUN --> SESS
    CRON --> DB
    HOOKS --> DB
    ADAPT --> DB
    API --> CFG
    API --> LOGS

    classDef client fill:#EDE7F6,stroke:#5E35B1,color:#1F1A2E
    classDef core fill:#E0F2F1,stroke:#00796B,color:#10302B
    classDef state fill:#FFF3E0,stroke:#EF6C00,color:#3B2200
    classDef ext fill:#F5F5F5,stroke:#616161,color:#212121,stroke-dasharray:4 3
    class TUI,WEB,CLI,MSG,HOOK client
    class API,RUN,TOOLS,CRON,CHAN,HOOKS,ADAPT core
    class CFG,SESS,DB,LOGS state
    class LLM,HOST,DOCKER ext
```

Everything an operator or integration can do enters through one authenticated API. The agent runtime is the only component that calls models and tools, and every subsystem owns its own persistence.

### Agent request lifecycle

```mermaid
sequenceDiagram
    autonumber
    actor User
    participant Client as TUI / Web UI / CLI / Channel
    participant Gateway
    participant Session as Session store
    participant Provider as Model provider
    participant Tools as Tool registry

    User->>Client: Send a message
    Client->>Gateway: agent.send (authenticated WebSocket or POST /api/chat)
    Gateway->>Gateway: Validate input, take the session slot and a global run permit
    Gateway->>Session: Persist the user turn and mark the session busy
    loop Until the answer is complete or agent.max_rounds is reached
        Gateway->>Provider: Send the compacted conversation
        Provider-->>Client: Stream agent.thinking / agent.delta events
        opt The model requests a tool
            Gateway->>Tools: Run the tool after policy and access checks
            opt A shell command needs approval
                Gateway-->>Client: exec.approval.requested
                Client-->>Gateway: exec.approvals.resolve (allow or deny)
            end
            Tools-->>Gateway: Bounded tool result
            Gateway->>Session: Atomic checkpoint
        end
    end
    Gateway->>Session: Persist the final turn
    Gateway-->>Client: Done, with the session ID
```

If the client disconnects, aborts or the deadline passes, the gateway keeps the partial answer, closes any unfinished tool call with an error result and marks the turn as interrupted, so a session is never left half-written.

### Deployment and trust boundaries

```mermaid
flowchart TB
    subgraph Native["Native process (Windows, Linux, macOS)"]
        direction LR
        NATIVE_BIN["waseemos<br/>gateway + TUI + web UI"]
        NATIVE_HOME["WASEEMOS_HOME<br/>config · sessions · SQLite · logs"]
        NATIVE_BIN --- NATIVE_HOME
    end

    subgraph Container["Hardened container (Linux)"]
        direction LR
        CONT_BIN["waseemos (static musl)<br/>UID/GID 65532 · read-only root<br/>all capabilities dropped"]
        CONT_HOME["mounted volumes<br/>data · workspace"]
        CONT_BIN --- CONT_HOME
    end

    subgraph Untrusted["Outside the trust boundary"]
        direction LR
        PROVIDERS["Model APIs and local Ollama"]
        PLATFORMS["Messaging platforms"]
        SANDBOX["Docker sandbox<br/>no network · read-only root"]
        WASM["WASI adapter modules<br/>one call · bounded CPU and memory<br/>no network, files or credentials"]
    end

    OPERATOR["Operator<br/>loopback by default<br/>token or password required on a network bind"]

    OPERATOR --> Native
    OPERATOR --> Container
    Native --> PROVIDERS
    Native --> PLATFORMS
    Container --> PROVIDERS
    Container --> PLATFORMS
    Native -. opt-in .-> SANDBOX
    Native -. signed and approved only .-> WASM

    classDef trusted fill:#E0F2F1,stroke:#00796B,color:#10302B
    classDef operator fill:#EDE7F6,stroke:#5E35B1,color:#1F1A2E
    classDef untrusted fill:#F5F5F5,stroke:#616161,color:#212121,stroke-dasharray:4 3
    class OPERATOR operator
    class NATIVE_BIN,NATIVE_HOME,CONT_BIN,CONT_HOME trusted
    class PROVIDERS,PLATFORMS,SANDBOX,WASM untrusted
```

Host shell commands (`exec`, `process`) run with the operating-system permissions of the gateway user. Docker `sandbox_exec` and WASI adapters are the two isolated paths: the sandbox has no network and a read-only root, and a WASI module runs only when its exact digest has a signed, unexpired approval.

## Documentation map

| Document | Contents |
| --- | --- |
| [WORK.md](WORK.md) | Binding real-only engineering rules, Definition of Done, architecture guardrails, verified audit evidence and the prioritized `OPEN` backlog (`W-P0-*`, `W-P1-*`, `W-P2-*`) |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Execution lifecycle, session persistence/cancellation semantics, crate integration table, parallel protocol/session contracts and inert configuration fields |
| [docs/providers.md](docs/providers.md) | Protocol adapters, presets, credential/base-URL precedence, `request_options`, thinking mappings, Codex CLI login and inference, provider probes |
| [docs/one-key-providers.md](docs/one-key-providers.md) | One-key provider onboarding (`providers.autoconfigure`), live model discovery/ranking (`providers.models`), automatic same-provider model failover and the Quick connect / Live models Web UI |
| [docs/free-tier-router.md](docs/free-tier-router.md) | Encrypted free-tier key vault, official quota probes, `auto` failover routing and the Free quota Web UI tab |
| [docs/plugins.md](docs/plugins.md) | WorkBuddy-style plugin packs: manifest format, install/enable/remove RPC, agent skill merge rules, Web UI Plugins page |
| [docs/ui-design-system.md](docs/ui-design-system.md) | Obsidian & Indigo Web/TUI visual tokens and the rules for wiring live adapter status into the UI |
| [docs/adapters/README.md](docs/adapters/README.md) | Adapter architecture, implemented trust/package/WASI boundary, status catalog, phase contracts, security model and Mermaid diagrams |
| [docs/operations.md](docs/operations.md) | Docker Compose, read-only container hardening, data files and lock semantics, complete environment-variable table, logging/tracing and `container-smoke.sh` |
| [docs/error-bot.md](docs/error-bot.md) | Independent GitHub CI error-check bot: triggers, real log analysis, `/check-errors` command, report format and local dry-run |
| [STATUS.md](STATUS.md) | Current hosted CI results, root causes fixed in the latest sessions and the remaining open items |
| [verification/](verification/) | Committed JSON verification evidence and branding asset provenance |
| [IMPLEMENTATION.md](IMPLEMENTATION.md) | **Historical** dated log (2026-10-16 to 2026-10-18) from an earlier checkout at `C:\Users\waseem\Desktop\waseemos-rust`; preserved verbatim with a historical notice at the top |
| [IMPLEMENTATION_SUMMARY.md](IMPLEMENTATION_SUMMARY.md) | **Historical** April 2026 report; its completion and production-readiness claims were not substantiated |

## Start here

Run `waseemos` (or `target/debug/waseemos.exe` after building) with no arguments — or `waseemos tui` — to open the terminal UI.

First-launch profile when the selected config file **does not exist** (`crates/waseemos-cli/src/launch.rs:4–30`):
- Saves a config with `agent.model = "ollama/qwen3:1.7b"`, `max_tokens = 2048`, `context_tokens = 6144`, `thinking = "high"`, `max_rounds = 64`, `access = "full"`, `coding_mode = true`, `browser.enabled = true` and Ollama `request_options.options.num_ctx = 8192`.
- Then applies environment overrides (`io::apply_env_overrides`) **in memory** for that process and creates the workspace directory (`agents.defaults.workspace`, default `~/waseem`).
- If the config file already exists, it is loaded unchanged and only environment overrides are applied in memory.

Note the difference from `waseemos onboard`: the wizard uses defaults `ollama/qwen3:0.6b` and workspace `~/waseem` (`onboarding.rs`). You can also configure through terminal Settings (Overview → Gateway settings) or by editing a validated JSON5 config file.

1. Use **← / →** to choose **AI**, then **Enter**. Use **↑ / ↓** to select a provider and **Enter** or **Edit** to configure it. **F4** is also available. **F3** opens the live Adapters view.
2. Click **Start**, or press **Esc** to reach the page bar, **↑** to reach service buttons and **Enter** on **Start**. **F8** is the shortcut.
3. Choose **Chat** and press **Enter**, or use the **Open** service button for the browser workspace. **F2 / F10** remain available.

Local Ollama inference requires a running Ollama service and downloaded model:

```powershell
ollama serve
# In another terminal:
ollama pull qwen3:1.7b
```

The executable embeds the terminal UI, gateway server, web HTML/CSS/JavaScript and branding SVG/ICO assets. It needs no Node.js runtime or separate web asset directory. Model weights, credentials, configuration, session JSON files, cron SQLite and logs are external data on disk. Ollama, Codex CLI, Chromium/Edge, AWS CLI v2 and channel backends (`signal-cli`, BlueBubbles Server, macOS Messages) are external prerequisites, not bundled engines.

## Docker and error diagnostics

Docker deployment, optional local Ollama, private token-file setup, persistent data, request IDs, JSON logs and container smoke tests are documented in [Operations](docs/operations.md). Docker is optional for a native Windows EXE. The container runs as non-root `65532:65532` on a read-only root filesystem with dropped capabilities and serves the embedded web UI; Windows desktop control remains a native Windows-only feature.

- `waseemos doctor` prints the JSONL log directory, probes real Docker daemon availability via `Sandbox::is_available()` (5s limit), reports config path presence, runs `validate_config`, checks `assert_gateway_auth_configured` plus non-loopback token/password requirement, and probes binding the **configured** `gateway.bind` address (`loopback`/`localhost` → `127.0.0.1`, else the IP literal) on `<port>` (`W-P1-18`). It exits **0** only when all checks pass and **non-zero** on invalid config, missing non-loopback auth, or occupied configured bind/port.

- Except for the hidden `healthcheck` subcommand (which runs before logging initialization), CLI and TUI write daily JSONL diagnostics to `WASEEMOS_LOG_DIR` or `<WASEEMOS_HOME>/logs` with seven-file retention (`main.rs:182–209`).
- Every HTTP response carries a server-generated `x-request-id` (`trace_request` overwrites client-supplied values). Set `WASEEMOS_LOG_FORMAT=json` (exact string `"json"`) for JSON on stderr, `--no-color` for `Compact` stderr format, and `RUST_LOG` for module filters. In terminal mode console logging is disabled so tracing never corrupts the TUI; JSONL file logs still run.

## Terminal controls

| Key | Action |
| --- | --- |
| ← / → | Choose pages or action buttons; move the text cursor while typing |
| ↑ / ↓ | Enter page content, select list entries/form fields, or change action-button rows |
| Enter / Space | Enter activates the selected page/control; Space also activates focused buttons |
| Tab / Shift+Tab | Move focus between pages, content and buttons; move between setup fields while editing |
| Esc | Cancel an active setup edit; otherwise return to pages while preserving the chat draft |
| Mouse | Click page tabs, list rows and action buttons; wheel scrolls lists/conversation/activity |
| F1–F7 | Overview, chat, adapters, providers, automation, files, activity |
| F8 | Start or stop the gateway (`F8 Start` when offline, `F8 Stop` when online) |
| F9 | Enable or disable the browser UI (`webui.set`, persisted to disk config) |
| F10 | Open the browser workspace (builds URL from configured bind/port and puts base64url token/password in `#auth=`) |
| F11 | Check Codex CLI status and start official `codex login` in-process via `waseemos_providers::login` (same CLI path as the Web UI Codex panel, which uses WS `auth.*`) |
| F12 / Ctrl+C | Quit; stop a gateway owned by this terminal |
| Ctrl+N | Start a fresh chat session (`tui:<pid>-<new nanos>`) |
| Ctrl+X | Cancel an active model request by closing the WebSocket; the gateway finalizes the interrupted turn (partial output and completed tool results persisted) and cancels any pending execution approval (`W-P0-02`) |
| Home / End / Delete / Backspace | Edit text at the current cursor position |

Important terminal behaviors verified in code:
- **External gateway stop:** `StartGateway` connects to an already-running gateway without owning its process (`actions.rs:40–74`). Pressing **F8 / Stop** while viewing that external gateway sends `gateway.stop` RPC to it and polls until it goes offline (`actions.rs:75–95`) — it stops that external process, not just your view. `SaveGateway` refuses to change network/auth settings while an external gateway is healthy (`actions.rs:179–211`).
- **Secrets:** Provider keys and gateway credentials are masked with `•`, excluded from activity logs and retained when left blank. Settings are validated (`validate_config` plus non-loopback auth check) and saved atomically; network changes restart an owned gateway.
- **Chat protocol:** TUI chat handles `agent.delta` and `agent.tool` events and surfaces a `"Thinking…"` status indicator on `agent.thinking` events (`tui/lib.rs`). Its local UI event channel has capacity 256.
- **Activity page (`ACTIVITY`):** Renders in-memory TUI activity entries (maximum 500), **not** the JSONL log files on disk.
- **Adapters page (`F3`):** Reads `adapters.slots.list` from the running authenticated gateway and refreshes every five seconds while open. It distinguishes connected channels from local host tools and marks unimplemented slots explicitly.
- **Gateway settings:** Open the Overview page and choose **Gateway settings** from its action row. This keeps F8 available for starting or stopping the gateway.
- **Automation delete confirmation (`W-P1-23`):** Pressing `d` in Automation arms a two-step confirmation (`Press d again to delete '<name>' (Esc to cancel)`); moving selection, switching pages or pressing `Esc` cancels without deleting.
- **TUI session resume (`W-P1-23`):** Each TUI launch starts a new `tui:<pid>-<nanos>` session ID (`app.rs`), and the Chat **Resume** button loads prior stored sessions via `sessions.list` / `sessions.history`.

## Browser workspace

The embedded web UI is served by `waseemos-web` from fixed in-binary assets: a single-page app with gateway status, measured RPC latency, conversation accounting, streaming chat, durable session history, provider setup, a live adapter/connection catalog, scheduled jobs, workspace file previews and browser-local activity.

The browser opens directly to chat with recent conversations in one sidebar, a centered conversation and a rounded composer. The light and dark palettes use the Obsidian & Indigo design system with teal live-state indicators and amber Rust accents. Use the sun/moon button to switch themes; explicit choices persist in `localStorage` and otherwise follow the system theme. On mobile, the menu button opens the conversation/navigation drawer. The Adapters & connections page reads authenticated `adapters.slots.list` data and keeps implementation, configuration, enabled, connected and available states distinct.

Committed screenshots from an earlier packaged-UI verification session (files present in `docs/images/` and visually inspected during this audit; not re-captured in this pass):

| Light | Dark |
| --- | --- |
| ![Light conversation interface](docs/images/web-light.png) | ![Dark conversation interface](docs/images/web-dark.png) |

Mobile previews: [light](docs/images/web-mobile-light.png), [dark](docs/images/web-mobile-dark.png).

Serving, authentication and data behavior:
- `GET /` returns embedded `index.html` with `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`; `GET /assets/{*path}` serves a fixed **28-file** allowlist (5 root files, 5 `core/*.js`, 11 `features/*.js`, 7 `styles/*.css`) with `Cache-Control: no-cache` and `nosniff`. Unknown assets return `404`. There are no external CDN or font URLs, and model/config text is rendered through DOM `textContent` nodes rather than `innerHTML`.
- The static HTML/CSS/JS shell is **not** authenticated by HTTP basic/token headers; it is served whenever `gateway.web_ui` is enabled. All data flows over `/ws` after `connect`. Opening via TUI `F10`/`Open` passes credentials in the `#auth=<base64url>` URL fragment, which `app.js` reads and immediately removes from the address bar with `history.replaceState` (`app.js:141–153`).
- Turning the web UI off (`webui.set {enabled:false}` or F9) persists the setting to disk, returns `503` on `/` and `/assets/*`, closes browser WebSockets and rejects `/ws` upgrades that carry an `Origin` header (`ws_handler.rs:28–49`). Non-browser API/WebSocket clients without an `Origin` header (CLI/TUI `GatewayClient`) continue to work.
- Status refreshes every **5,000 ms** (`app.js:130–139`) while connected and not loading/polling.
- Session sidebar labels use `sessionLabels(ids)` (`core/dom.js`) to assign pairwise-distinct labels for colliding prefixes (with the full `session_id` exposed in each row's `title` tooltip).
- Activity in the Web UI shows browser-local events (in-memory, max 500), not gateway JSONL log files.
- Chat composer image attachments (`features/chat.js:199–228`) are re-encoded in a browser `<canvas>` to **JPEG quality 0.82, max 1024 px on a white background** — flattening transparency and dropping GIF animation — with client-side checks of ≤4 images and ≤1 MiB combined base64. Files preview attach (`features/files.js:78–90`, `addPreparedImage(selected)`) and TUI Files attach (`lib.rs:288` sending `image.base64`/`image.mime`) both use the server's `ImageAttachment` returned by `files.read`/`workspace_files::attachment` — **not the original raw file bytes**: `workspace_files::attachment` (`workspace_files.rs:140–161`) decodes the source image (≤16 MiB file, ≤8192 px, ≤128 MiB alloc), thumbnails it to fit **1024×1024**, converts to RGB8 and re-encodes as **JPEG quality 80** (rejecting if the JPEG exceeds **600 KiB**), returning `media_type: "image/jpeg"` and base64 of that JPEG. The gateway independently enforces magic bytes, decode limits and the ≤4 / ≤1 MiB combined base64 limits on both `/api/chat` and `agent.send`.
- `Test with real model` (`features/providers.js`) runs in a dedicated temporary session (`provider-test-<uuid>`), reports a non-empty streamed response and latency inline in `#provider-test-result`, leaves the user's active session, composer draft and attached images untouched, and requests deletion of the temporary session afterwards. Empty responses are errors; a failed temporary-session cleanup is shown inline and logged instead of being silently discarded. It is a real model round trip, not a canned check.
- Reset (`#reset-session`) and Delete (`#delete-session`) buttons both ask `confirm()`, call `sessions.reset` / `sessions.delete` (`chat.js`), close any browser pages owned by that session (`W-P1-21`), and refresh `sessions.list` from the server checking `result.deleted`.
- **AI providers page (`W-P2-11`):** compact layout that fits a 1366×768 laptop viewport without page scrolling — title row, summary strip (active model, configured keys, ready providers, auto-switch state), Quick connect card (provider auto-detect + API key + automatic-steps hint + step-by-step result checklist), Live models panel (single-line active-model card, filter, **↻ Refresh list**, up to five live model rows with one-click **Use model**) and a collapsed **Advanced settings** disclosure holding the Codex official-account card, the provider cards and the full manual editor (`#provider-form`, unchanged field IDs and handlers). Buttons share one size system (40 px default, 36 px toolbar, 34 px top bar, 26 px row actions); status pills use semantic `positive`/`warn`/`accent`/`neutral` classes; tokens and controls were refreshed in `styles/base.css` + `styles/design.css` (14 px input text, higher-contrast muted/faint text, visible focus rings, responsive single-column layout below 1100 px and 760 px). The same final stylesheet pass fits every other tab (Overview, Free quota, Plugins, Adapters & connections, Automation, Workspace files, Activity, Settings) inside a 1366×768 laptop viewport without page-level scrolling: unbounded lists (sidebar chats, overview provider/activity lists, plugin cards, the 3-column adapter catalog, raw configuration JSON) scroll inside bounded panels, and `#quota` deep links open the Free quota tab like every other view. Below a 700 px viewport height (maximized browser on a 1366×768 laptop) a height media query compacts the sidebar and Overview/Free quota/Settings so all ten tabs still fit at 1366×650 and 1280×650; the provider list inside Advanced settings is bounded and scrolls internally; model-list and summary labels reflect live state (`NO MATCH`, `X OF Y MODELS`, `7 of 16`, `On · live list unavailable`), and a failed one-key connect hides the green success hints until the form is edited.
- **Plugins page (`W-P1-27`):** Install bundled skill packs with one click from the Plugins catalog (`plugins.catalog/install_pack`), or install and update local or public HTTPS Git packs through `plugins.list/install/install_git/update_git/set_enabled/remove`. Git sources record ref/commit, validate skill metadata and dependencies, and never execute repository code. Each agent task loads only relevant skills; the runtime skills tool can search, load, unload, and report active skills. See [docs/plugins.md](docs/plugins.md).
- **Model select (`W-P1-27`, extended in `W-P2-11`):** the header model override and the provider editor Model ID are inputs with native `<datalist>` selects (`#model-options`, `#provider-model-options`) populated from `providers.list` `models` arrays — the active model plus real catalogs where they exist, always as qualified `provider/model` IDs (official Codex account `models_cache.json` slugs as `codex/<slug>`, local Ollama `/api/tags` names as `ollama/<name>` with a 500 ms probe covering connect and body). The providers page additionally loads the **live model list** from the provider's own API (`providers.models`) into the Live models panel, where any listed model can be made active with one click. Free entry remains possible; no model names are invented.
- **One-key provider setup and automatic model switching (`W-P2-11`):** the AI providers page leads with a Quick connect card that asks only for an API key (`providers.autoconfigure`). The gateway detects the provider from the key prefix, fills base URL, wire protocol, env-var name and auth flag from `PROVIDER_PRESETS` (`waseemos-providers/src/discovery.rs`), verifies the key against the provider's live model endpoint, ranks the returned chat models deterministically (`rank_models`), persists the provider config and `agent.model`, and caches the catalog in `model-catalog.json`. At run time `create_routed_provider` wraps the active model with up to three same-provider fallbacks from that catalog (`FailoverProvider`): pre-stream 429/402/404/model-400/5xx/transport failures transparently retry the next candidate and a successful failover is persisted to `agent.model` unless the request pinned an explicit `model`. HTTP failures are matched by status code (`API error (402 Payment Required)` and similar), and when every candidate of a multi-model route fails the run reports `no model candidate could serve the request`. Authentication failures (401/403) are never retried on another model. Provider-listed free-tier models (`:free` on OpenRouter, `-free` on Together) rank ahead of every paid model and are always tried first as failovers, so an auto-picked model runs on a key without credits. Manual identifier / model ID / base URL / protocol / env fields remain available under the collapsed **Advanced settings** disclosure. See [docs/one-key-providers.md](docs/one-key-providers.md).
- **Web sign-in (`W-P1-27`):** the auth dialog is a login form (token/password) with an optional *Remember this sign-in* checkbox persisting credentials to this browser's `localStorage` only, auto sign-in on load, and a **Sign out** button that clears stored credentials and disconnects. Failed credential attempts clear remembered credentials. Transient socket drops trigger bounded exponential-backoff reconnection with jitter (up to 8 attempts, capped at 15 s + jitter) and pause status polling while the tab is hidden; credential failures and explicit sign-out do not auto-reconnect. Provider-level Codex account sign-in remains the separate Codex panel (`auth.login`).
- **Codex panel buttons (`W-P0-01`, fixed; `W-P1-26` inference):** The Codex panel buttons (`#codex-status`, `#codex-login` in `index.html`, calling `auth.status`/`auth.login` in `features/providers.js`) are routed over `/ws` to `GatewayState::control_rpc` (`control.rs` via `ws_handler.rs`) and call the real `waseemos_providers::login` CLI (`codex login status` / `codex login`, with `WASEEMOS_CODEX_PATH` override). TUI **F11** uses the same in-process helper. `auth.status` returns `{"status":"signed_in"|"signed_out"|"login_running","message":...}`; `auth.login` returns `{"running":bool,"message":...}`; both require `{"provider":"codex"}` (other providers get `REQUEST_FAILED`). Once signed in, the panel opens the `codex` provider editor and `codex/<model>` runs real inference through `codex exec --json` (`waseemos-providers/src/codex.rs`); the catalog reports `account_signed_in` truthfully and repeated identical toasts are deduplicated.

### Timeouts, Cancel and session persistence

- Browser WebSocket RPC timeouts (`assets/core/rpc.js:9–21,114–136`) use a **resetting per-message idle timer**: `agent.send` uses `(agent.response_timeout_secs + 30) × 1000` ms loaded from `agent.settings` at connect (fallback 330,000 ms), re-armed on every `agent.delta`/`agent.thinking`/`agent.tool` event; all other methods use 15,000 ms, extended for slow discovery calls by `METHOD_IDLE_MS`/`methodIdleMs` (`assets/core/rpc.js`): 60,000 ms for `providers.models` and `providers.autoconfigure`, 30,000 ms for `quota.probe` and 200,000 ms for `plugins.install_git`/`plugins.update_git`. Control RPCs are dispatched concurrently on one socket (bounded at 16 in-flight per connection, `ws_handler.rs`), so a slow provider discovery call never blocks `gateway.status`, `plugins.list` or any other request (regression: `tests/concurrent_rpc.rs`). When the `agent.send` timer fires the browser sends a real `agent.abort` RPC and closes the socket only if the abort does not settle within 1.5 s (`W-P0-02`).
- Rust `GatewayClient` (`waseemos-gateway/src/client.rs`) opens a **new WebSocket per RPC call**, sends `connect`, then the method, and closes the socket on completion. It has a **10 s** TCP/WS connect timeout and its per-message idle timeout is derived from `response_timeout_secs + 30` via `from_config` (fallback 300 s for `new`), matching the server deadline (`W-P0-02`).
- **Durable turn journaling and cooperative abort (`W-P0-02`):** `run_message_inner` (`runtime.rs`) persists the user message and incremental checkpoints through a detached per-run writer task (atomic rename via `SessionStore::save_blocking_at`) after each completed tool call and at throttled 250 ms intervals during streaming (`AgentRunner::checkpoint_streaming`). The session mutex is **not** held across the model run; a per-session `run_gate` serializes concurrent runs while reads stay responsive. `is_processing` is set `true` while a run is active. `agent.abort` (`{session_id}` → `{"aborted": bool, "session_id"}`) signals cooperative cancellation on the same socket (whitelisted while `agent.send` is streaming); `gateway.stop` and `GatewayService::stop` abort all active runs. If the outer run future is dropped (socket close, cancel, timeout, shutdown), the writer finalizes the partial turn: `interrupted: true`, `is_processing: false`, partial assistant text kept, and every orphaned `tool_use` closed with a synthetic error `tool_result` (`close_orphaned_tool_calls`) so providers never see unmatched tool calls. A session file loaded with `is_processing: true` after a restart is finalized the same way (`SessionStore::open_with_policy`). `sessions.reset`/`sessions.delete`/`sessions.patch` return `SessionWriteConflict` while a run is active. **Global run concurrency (`W-P1-02`):** `GatewayState` holds a real `tokio::sync::Semaphore` sized from `agents.defaults.max_concurrent_runs` (default **4**, validated `1..=64`; restart required). Every run — `agent.send`, `/api/chat`, cron, webhook and channel-triggered — acquires a permit **after** the per-session gate, so same-session turns queued behind an active run never consume global capacity. When saturated, a run is rejected immediately with `Maximum concurrent agent runs reached`: WS `agent.send` returns `ok:false` code `BUSY`, HTTP `/api/chat` returns `503` (SSE emits an `error` event). The permit is held by the run future and released on completion or drop (disconnect, `agent.abort`, timeout, shutdown); a drop guard also removes the session's run registration so `is_running` never sticks after an abandoned run.

## Providers and authentication

Protocol adapters (`ProviderConfig.api_format` strings): `"anthropic"` (Messages SSE), `"openai"` (Chat Completions SSE), `"openai-responses"` (Responses SSE), `"google"` (Gemini SSE), `"ollama"` (Ollama NDJSON), `"bedrock"` (non-streaming AWS CLI v2 `bedrock-runtime converse` subprocess) and `"codex"` (official Codex CLI `codex exec --json` subprocess, account sign-in only). Custom/preset endpoints can also use `"openai-compatible"`.

- **Eight built-in compatible presets:** `openai` (default protocol OpenAI Responses), plus `deepseek`, `groq`, `mistral`, `openrouter`, `together`, `xai` and `lmstudio` (default Chat Completions for those seven). Prefix-based `api_format` defaults when `api_format` is omitted: `openai` → Responses, `anthropic` → Anthropic, `google`/`gemini` → Gemini, `ollama` → Ollama, `bedrock` → Bedrock, `codex` → Codex CLI, `openai-compatible` and presets → Chat Completions.
- Credentials come from `ProviderConfig.api_key` (non-blank) → environment variable (`api_key_env` override; defaults include `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY` — not `GOOGLE_API_KEY` — `OLLAMA_API_KEY` or `<PROVIDER>_API_KEY` for custom names) → `auth-profiles.json` in `WASEEMOS_HOME` (only when `auth_required` is true and no explicit/env key was set). `api_key_header` applies only to `openai`, `openai-compatible` and `openai-responses`.
- `request_options` merge into native request bodies for Anthropic, OpenAI/compatible, Responses, Gemini and Ollama (unsupported and rejected for Bedrock). Protocol/conversation fields (`model`, `messages`/`input`/`contents`, `system`/`instructions`/`systemInstruction`, `tools`, `stream`, etc.) are protected from override. Bedrock rejects `base_url`, non-empty `request_options` and `api_key` overrides and requires AWS CLI v2 on `PATH` with authorized credentials and `region`. Codex rejects `api_key`, `api_key_env`, `api_key_header`, `base_url`, `region` and `request_options` — it authenticates exclusively through the official CLI account sign-in.
- Thinking levels are `off | minimal | low | medium | high | xhigh` (exact lowercase strings; `xhigh` not supported on all models/protocols; for Bedrock and generic `openai-compatible` providers the level is a no-op (no portable request field exists; the model's native default applies, see [providers.md](docs/providers.md)); Codex passes the level to the official CLI, which validates it against the selected model — see [providers.md](docs/providers.md)).

See [provider setup](docs/providers.md) and [local protocol configurations](configs/local-apis.json). Hosted services require your real credentials and permitted model IDs.

**Codex and Antigravity boundary:** Codex support invokes the installed official `codex` CLI for account login (`codex login status` / `codex login`, `waseemos-providers/src/login.rs`, `waseemos-gateway/src/login.rs`) **and** for real inference: `codex/<model>` runs `codex exec --json` in a read-only sandbox and streams the CLI's JSONL events (`waseemos-providers/src/codex.rs`, `W-P1-26`, verified by `verification/verification-codex-integration.json`). Tokens are never read or exported; image attachments and API-key/endpoint overrides are rejected with explicit errors. Consumer Antigravity account wrapping is not implemented. Qwen can be used through local Ollama or a compatible API; no discontinued free OAuth flow is advertised.

## CLI and configuration

```powershell
cargo build -p waseemos-cli --locked
./target/debug/waseemos.exe --help
./target/debug/waseemos.exe gateway
# In another terminal with the gateway running:
./target/debug/waseemos.exe agent --message 'Hello'
./target/debug/waseemos.exe agent --message 'Explain this repo' --model ollama/qwen3:1.7b --thinking low --session main
```

Global flags: `--config PATH` (explicit JSON5/JSON file) and `--profile NAME` (loads `<WASEEMOS_HOME>/profiles/<NAME>.json`; name must match `[A-Za-z0-9_-]+`) conflict with each other. `--verbose` and `--no-color` are global. `gateway` accepts `--port <u16>`, `--bind <addr>`, `--verbose` and `--force` (CLI `--port`/`--bind` overrides apply in memory for that process). The data-directory lock is now acquired **inside** `GatewayServer::start_with_config_path` before `cron.db` or sessions are opened, so `--force` is a deprecated no-op that never bypasses the lock (`W-P0-03`).

Subcommands (`crates/waseemos-cli/src/main.rs:44–161`):

| Command | Actual behavior |
| --- | --- |
| *(no subcommand)* or `tui` | Launches the interactive terminal UI (first launch writes the local Ollama starter config if absent) |
| `gateway [--port] [--bind] [--verbose] [--force]` | Starts the gateway HTTP/WS server and stays running until Ctrl+C or `gateway.stop`. Always acquires `<WASEEMOS_HOME>/gateway.lock` inside server start (before `cron.db`/sessions open) and holds it for process lifetime; a second instance on the same `WASEEMOS_HOME` fails with `gateway already running (lock held)`. **`--force` is a deprecated no-op and never bypasses the lock (`W-P0-03`)** |
| `agent --message <text> [--model] [--thinking] [--session <id>]` | Connects over WS to the configured gateway via `GatewayClient` (`session_id` default `"main"`), sends `agent.send`, streams `agent.delta` text to stdout and prints a trailing newline on success. It is a **WS client**, not an in-process agent |
| `send [--channel <kind>] --to <target> --message <text>` | Calls `gateway.send` over WS (default channel `"whatsapp"`), waits for the adapter's `send_message` future to complete and prints `{"accepted":true}` |
| `onboard [--install-daemon]` | Runs the interactive setup wizard. `--install-daemon` is rejected with an explicit error (`main.rs:287`). `W-P0-04` fixed: candidate configs are validated before saving, `"tailnet"` bind option is removed, secrets are read without echo (`secret_input.rs`), and wizard failure exits non-zero. Tailscale and sandbox config fields are not in the schema (`W-P1-08`) |
| `providers` | Prints native protocol names, the 8 `COMPATIBLE_PROVIDERS` presets and configured custom provider names/base URLs from local config (does not contact them) |
| `doctor` | Prints log dir, real Docker probe result, config path status, validates config + auth, probes the configured bind/port and exits **non-zero** on invalid config, missing non-loopback auth or occupied port (`W-P1-18`) |
| `channels login` / `channels status` / `channels start <name>` / `channels stop <name>` / `channels logout <name> [--confirm]` | WS client wrappers (`W-P1-16`). `login` → `channels.login` (status, pending QR codes, and linking guidance). `status` → `channels.status`. `start <name>` → `channels.start`. `stop <name>` → `channels.stop` (disconnects without logging out). `logout <name>` → `channels.logout` (only supported for logout-capable adapters such as `whatsapp` with `--confirm`; bot-token and external-daemon channels fail non-zero and point to `channels stop`) |
| `adapters slots list [--json]` | Calls authenticated `adapters.slots.list`; default output is a state table, `--json` prints schema version 1 and raw source facts |
| `adapters packages install|list|run` | Trust-backed immutable package install/list and exact-version one-shot WASI invocation |
| `pairing list` / `pairing approve <channel> <code>` | Calls `pairing.list` / `pairing.approve` over WS |
| `version` | Prints `⚡ WaseemOS v0.1.0` and author name (`main.rs:399–402`). Note: `--help` long text (`main.rs:21`) and `Cargo.toml` authors also embed a personal phone number (`W-P2-03`) |
| `update [--channel ...]` | Always fails with exit 1: `"No signed release source is configured. Build and install from the verified source checkout."` |
| `healthcheck` *(hidden)* | Used by container HEALTHCHECK. Connects raw TCP to `127.0.0.1:<--port>` (default 18789) and sends `GET /api/health` with a 3-second timeout, exiting 0 only on HTTP status `200` (`healthcheck.rs`). Runs before tracing initialization |

Configuration and data-directory facts:
- Config files are parsed as **JSON5** (`json5::from_str`: comments and trailing commas accepted). Default path is `<WASEEMOS_HOME>/waseemos.json` where `WASEEMOS_HOME` defaults to `~/.waseemos`.
- **Product naming and legacy fallback:** the product brand is **WaseemOS**, the executable is `waseemos` (`waseemos.exe`), and Rust crates are named `waseemos-*` (`waseemos_*` in Rust source; binary package `waseemos-cli`). Default data-home resolution order in `paths::waseemos_home()` is: `WASEEMOS_HOME` → legacy `WASEEMBOT_HOME` → existing `~/.waseemos` → existing legacy `~/.waseembot` → fresh `~/.waseemos`. `config_path()` uses `<home>/waseemos.json` and falls back to an existing `<home>/waseembot.json` when the new file does not yet exist. Every `WASEEMOS_*` runtime environment variable (`env_compat::var`/`var_os`) also accepts its legacy `WASEEMBOT_*` counterpart when the new variable is unset (`WASEEMOS_GATEWAY_TOKEN`/`WASEEMBOT_GATEWAY_TOKEN`, `WASEEMOS_MODEL`/`WASEEMBOT_MODEL`, `WASEEMOS_SKIP_CRON`/`WASEEMBOT_SKIP_CRON`, `WASEEMOS_CODEX_PATH`/`WASEEMBOT_CODEX_PATH`, etc.).
- `load_config` returns full defaults if the file does not exist, and **does not** call `validate_config`. Validation runs at gateway state construction, `RuntimeSettings` saves, TUI `GatewayForm::apply` and `doctor`.
- Config structs use `#[serde(default, deny_unknown_fields)]` (`W-P1-08`): **unknown or misspelled keys are rejected with an explicit error naming the unknown field and the config file path** (e.g. `Failed to parse config file <path>: ... unknown field 'max_token'`) instead of being silently ignored and erased on save. Setting keys can be `agent.configure` only for the keys listed in its contract; for new keys edit `waseemos.json` or run `onboard` again.
- **`--config` and `--profile` select only the config file.** Sessions (`<home>/sessions/`), `cron.db`, `pairing.json`, `gateway.lock`, `auth-profiles.json`, logs (`<home>/logs/`) and the default workspace (`~/waseem`) are shared via `WASEEMOS_HOME` and `agents.defaults.workspace` unless `WASEEMOS_HOME` and `agents.defaults.workspace` are also separated.
- **Environment variables and `.env`:** The gateway/CLI applies `TELEGRAM_BOT_TOKEN`, `DISCORD_BOT_TOKEN`, `SLACK_BOT_TOKEN` (+ optional `SLACK_APP_TOKEN`), `WASEEMOS_PORT`, `WASEEMOS_OLLAMA_URL` and `WASEEMOS_MODEL` via `io::apply_env_overrides` — **note that setting a Telegram, Discord or Slack bot token environment variable also forces `enabled = true` for that channel** (setting `SLACK_BOT_TOKEN` alone fails startup if `SLACK_APP_TOKEN` is missing). `.env` files are **never** loaded and login-shell environments are never imported — the uncalled environment-loader infra modules were deleted in `W-P1-04`; set variables in your shell, service manager or Compose `environment:`. `OLLAMA_HOST` is a provider-factory fallback when neither provider `base_url` nor auth profile `base_url` is set. Full env table and side effects are in [docs/operations.md](docs/operations.md).
- **Removed inert fields (breaking change in `W-P1-08`, previously tracked under that item):** former no-effect fields were deleted from the schema and are now rejected as unknown keys: `gateway.verbose` (use CLI `gateway --verbose` or `RUST_LOG`), `gateway.auth.allow_tailscale` and `gateway.tailscale.*` (Tailscale serve/funnel and trusted header auth are not implemented; the auth module has no Tailscale branch or header handling), `browser.color`, `browser.control_url` (`browser.enabled` is active), `agents.defaults.queue_mode` (`QueueMode` type removed), `SessionState.queue_mode` and `SessionState.activation` (`agents.defaults.activation` is active for group mention gating), `agents.defaults.sandbox` (`SandboxConfig` removed — `exec`/`process` always run native shell commands on host OS), channel `groups` on whatsapp/telegram/imessage, `telegram.webhook_url`, `discord.guilds` (`signal.auto_reconnect` / `reconnect_delay_secs` / `max_reconnect_attempts` are active again as real supervised-reconnect settings — see Signal row below). Existing `waseemos.json` files containing these keys must have them removed before startup. `ProviderConfig.region` is now explicitly Bedrock-only (setting it on any non-Bedrock provider fails `create_provider`). The duplicate `waseemos-config/src/defaults.rs` constants/`default_config()` were deleted so `WaseemosConfig::default()` is the single defaults source.

## Gateway interfaces

Authentication modes are `gateway.auth.mode`: `"none"`, `"token"` or `"password"`. Non-loopback TCP bind is refused at startup without token/password auth (`server.rs:47–52`, `:79–85`). Secrets compare using HMAC-SHA256 fixed-length tag comparison (`auth.rs`). `WASEEMOS_GATEWAY_TOKEN_FILE` (mutually exclusive with `WASEEMOS_GATEWAY_TOKEN`) reads a file up to 4096 bytes with trailing CR/LF stripped and no interior whitespace, setting `auth.mode = "token"` (`secrets.rs:7–19`, `main.rs:229–238`).

### HTTP routes

| Route | Auth and behavior |
| --- | --- |
| `GET /api/health` | **Unauthenticated.** Returns `{"status":"ok","version":"0.1.0"}` (`http_handler.rs:22–24`). Reports process HTTP liveness only — **not** model availability, provider credentials or channel connectivity |
| `POST /api/chat` | Authenticated JSON chat (non-stream JSON or `stream: true` SSE). Details below |
| `GET /ws` | WebSocket JSON-RPC upgrade (details below) |
| `POST /webhook/{id}` | HMAC-authenticated webhook endpoint (singular `/webhook`; details below) |
| `GET /` and `GET /assets/{*path}` | Embedded Web UI shell and 28-asset allowlist when `web_ui` is enabled (`503` when disabled; `404` unknown asset) |

`POST /api/chat` contract (`http_handler.rs`, `W-P1-18`):
- Request JSON (`ChatRequest` has `#[serde(deny_unknown_fields)]`): `message` (required string), `images` (optional array, default `[]`), `session_id` (optional string), `model` (optional string), `thinking` (optional `off|minimal|low|medium|high|xhigh`), `stream` (optional bool, default `false`).
- **Auth before body (`W-P1-18`):** the `AuthedChatRequest` extractor performs shutdown check, `ConnectInfo` extraction and `authenticate` **before** reading or parsing any body bytes, so unauthenticated clients get **401** `{"error":"Unauthorized"}` even for malformed JSON, unknown fields or >2 MiB bodies (no pre-auth parse work). Authenticated requests then get uniform JSON error bodies: **503** `{"error":"Gateway is shutting down"}` when shutting down; **400** `{"error":"Invalid JSON body: ..."}` for malformed JSON or unknown fields; **413** `{"error":"Request body exceeds the 2 MiB limit"}` for bodies >2 MiB; **401** `{"error":"Unauthorized"}` for Origin mismatch, non-loopback Host/peer on `mode: "none"`, or bad credentials; **400** `{"error":"Non-empty message and a valid session ID are required"}` for empty `message.trim()` or explicit `session_id` empty or >512 chars.
- Omitted `session_id` gets a fresh UUID v4. Successful non-stream run → **200** `{"session_id":..., "text":...}` (`text` is the concatenation of text deltas). Runner error → **502** `{"error":..., "session_id":...}` (note: runner-returned errors still persist partial session history); global run saturation → **503** `{"error":..., "session_id":...}`.
- With `"stream": true`, SSE events have event types `delta` (`{"delta"}`), `thinking` (`{"delta"}`), `tool` (`{"tool","call_id","is_error"}`), `done` (`{"session_id"}`) and `error` (`{"error","session_id"}`), with keep-alive enabled.
- Images (`ImageInput` also has `#[serde(deny_unknown_fields)]`): fields `base64` and `media_type` only; at most **4** images; combined base64 string length ≤ **1 MiB**; PNG/JPEG/WebP/GIF magic-byte check plus decode limits (`MAX_IMAGE_DIMENSION` caps and allocation limits).
- Body size limits: the core sub-router (`/api/health`, `/ws`, `/api/chat`) carries `DefaultBodyLimit::max(2 MiB)` and `AuthedChatRequest` independently bounds the body to 2 MiB with a JSON 413 response. The webhook sub-router carries its own **10 MiB** limit and is merged *after* the core limit; tests confirm a signed 2.5 MiB webhook succeeds while a >2 MiB `/api/chat` body gets 413.

### WebSocket `/ws` contract

**Upgrade and connection checks** (`ws_handler.rs:28–99`, `auth.rs:349–361`):
- Maximum WebSocket message size: **2 MiB**.
- `Origin` header handling: if `Origin` is present and `gateway.web_ui` is disabled → **403**. If `Origin` is present, its authority (after stripping `http://` or `https://` and trailing `/`) must equal the `Host` header string exactly, else **403**. Non-browser clients that omit `Origin` skip this check.
- When `auth.mode == "none"`, upgrade is allowed only if peer IP `is_loopback()` **and** `Host` parses as an authority whose host is `"localhost"` or a loopback IP address (`127.x.x.x`, `[::1]`); otherwise **403**.
- If `Authorization: Bearer <secret>` is supplied on the upgrade request, it is mapped into both `token` and `password` for `connect`.
- **Authentication handshake:** Send `{"jsonrpc":"2.0","id":<id>,"method":"connect","params":{"token":...,"password":...}}` (omitted credentials serialize as `null`/`null` or can be omitted). Success result: `{"version":"0.1.0"}`. Bad credentials return `ok:false`, code `UNAUTHORIZED`, message `"Invalid gateway credentials"` and de-authorize/close that socket's broadcast registration. Any non-`connect` method before successful `connect` (when auth is enabled) fails with `UNAUTHORIZED` `"Authenticate with connect first"`. Under `auth.mode == "none"` on loopback, `connect` also succeeds and authorizes the socket.
- `id` may be a JSON string, number or null (default null when omitted); other `id` types fail with `INVALID_REQUEST`. Non-object/missing-method messages get `INVALID_REQUEST`.
- **Error envelope:** `{"jsonrpc":"2.0","id":<same id>,"ok":false,"error":{"code":...,"message":...}}` with string `code` values:
  - `INVALID_REQUEST` (malformed frame/params/`thinking` level/ID type)
  - `UNAUTHORIZED` (failed or missing `connect`)
  - `BUSY` (method not in the 8-method allowlist — `health`, `gateway.status`, `gateway.stop`, `webui.set`, `agent.abort`, `adapters.slots.list`, `exec.approvals.list`, `exec.approvals.resolve` — sent while this socket has an active `agent.send`; the final `agent.send` reply when the global concurrent-run cap is saturated: message `Maximum concurrent agent runs reached`; and `cron.run` when the cron command queue is saturated: message `Cron command queue is full; retry shortly`)
  - `REQUEST_FAILED` (dispatch returned `Err`, including unknown methods, validation errors, cron errors, channel errors)
  - `AGENT_FAILED` (agent run returned an error to `agent.send` — result `ok:false` with this code and error text)
- **Success envelope:** `{"jsonrpc":"2.0","id":<same id>,"ok":true,"result":<value>}`.

**Exact 57 live WS methods.** The following 57 methods are implemented on `/ws` (55 in `dispatch` plus `connect` and `agent.send` handled in the socket/stream loop):

| Group (count) | Live methods |
| --- | --- |
<!-- live-ws-methods:start -->
| Connection, health, status, web UI (5) | `connect`, `health`, `gateway.status`, `gateway.stop`, `webui.set` |
| Agent and workspace files (6) | `agent.send`, `agent.abort`, `agent.settings`, `agent.configure`, `files.list`, `files.read` |
| Sessions (5) | `sessions.list`, `sessions.history`, `sessions.reset`, `sessions.delete`, `sessions.patch` |
| Config, providers, auth, quota (11) | `config.get`, `providers.list`, `providers.configure`, `providers.models`, `providers.autoconfigure`, `auth.status`, `auth.login`, `quota.list`, `quota.set`, `quota.remove`, `quota.probe` |
| Plugins (8) | `plugins.list`, `plugins.catalog`, `plugins.install_pack`, `plugins.install`, `plugins.install_git`, `plugins.update_git`, `plugins.set_enabled`, `plugins.remove` |
| Channels (5) | `channels.status`, `channels.login`, `channels.start`, `channels.stop`, `channels.logout` |
| Adapter catalog/runtime (2) | `adapters.slots.list`, `adapters.packages.run` |
| Pairing and send (3) | `pairing.list`, `pairing.approve`, `gateway.send` |
| Execution approvals (3) | `exec.approvals.list`, `exec.approvals.request`, `exec.approvals.resolve` |
| Scheduled jobs (6) | `cron.list`, `cron.create`, `cron.update`, `cron.delete`, `cron.run`, `cron.runs` |
| Webhooks (3) | `webhooks.register`, `webhooks.list`, `webhooks.delete` |
<!-- live-ws-methods:end -->

**`auth.status` / `auth.login` are live over `/ws` (fixed in `W-P0-01`):** routed to `GatewayState::control_rpc` (`control.rs:39–51`) via `ws_handler::dispatch`, requiring `{"provider":"codex"}`. `agent.abort` is live since `W-P0-02`. The single source of truth for the wire contract is `waseemos-gateway/src/protocol.rs` (`W-P1-01`): `WsRequest`, `RpcSuccess`/`RpcFailure` with typed `ErrorCode` (`INVALID_REQUEST`, `UNAUTHORIZED`, `BUSY`, `REQUEST_FAILED`, `AGENT_FAILED`), `RpcNotification` (`agent.delta`/`agent.thinking`/`agent.context`/`agent.tool`), `BroadcastFrame` (shared with `broadcast.rs`) and the exhaustive `Method` enum plus `LIVE_METHODS` constant listing exactly these 57 methods. `ws_handler::dispatch` matches exhaustively on `Method`, so a new variant cannot compile without a handler decision; `adapters.slots.list` is a read-only, authenticated, source-backed 23-entry catalog; `waseemos adapters slots list` prints its independent status facts and `--json` returns the versioned response. `crates/waseemos-gateway/tests/protocol_sync.rs` asserts this table equals `LIVE_METHODS`, probes every listed method on a real `/ws` socket, and verifies that removed names such as `models.list`, `ping`, `config.patch`, `node.invoke` or `hooks.trigger` return `REQUEST_FAILED` with `gateway error: Unknown RPC method: <name>`.

Key parameters, results and notifications:
- `agent.send`: params `message` (required string), optional `session_id` (default `"main"`), `model`, `thinking` (must be a valid `ThinkingLevel` string or `INVALID_REQUEST`), `images` (`[{base64, media_type}]`). If `session_id` is empty or >512 chars or `message.trim()` is empty, `run_message_inner` returns an agent error reported as `AGENT_FAILED` over WS (whereas `/api/chat` pre-checks and returns HTTP 400). Streams notifications carrying the **original request `id`**: `{"jsonrpc":"2.0","id":<id>,"method":"agent.delta","params":{"delta":...}}`, `"agent.thinking"` (`{"delta":...}`) and `"agent.tool"` (`{"name","call_id","is_error"}`). Final reply is `ok:true` `{"session_id":...}` or `ok:false` code `AGENT_FAILED`. The turn is journaled durably while it runs (`W-P0-02`, see Timeouts above). While `agent.send` runs on a socket, only `health`, `gateway.status`, `gateway.stop`, `webui.set`, `agent.abort`, `adapters.slots.list`, `exec.approvals.list` and `exec.approvals.resolve` are served on that socket; all other methods on it receive `BUSY` `"Wait for the current agent response"`. Broadcast frames queued for that socket are forwarded after `agent.send` finishes; other authenticated operator sockets receive broadcasts live (`ws_handler.rs`). `agent.abort` (`{session_id}`) → `{"aborted": bool, "session_id"}` signals cooperative cancellation of the active run (`aborted: false` when idle).
- `adapters.slots.list`: optional `source`/`id` filters return `{"schema_version":1,"slots":[...]}` for 23 stable IDs. `implemented`, `available`, `configured`, `enabled`, `connected` and `platform_supported` are separate facts populated only when the mapped source can establish them; no credentials, local session paths or channel diagnostics are returned.
- `adapters.packages.run`: authenticated one-shot request `{adapter_id, version, permission, input}`. The Gateway locates the exact installed digest, rechecks its current signed grant, and runs the restricted WASI host; it returns the adapter's JSON response without claiming a persistent connection.
- `health`: `{"status":"ok","version":"0.1.0"}`. `gateway.status`: `{"version","uptime_secs","shutting_down","web_ui","sessions","quarantined_sessions","messages","reported_tokens","accounting_busy","model","channels":[{"channel","connected"}]}` — `quarantined_sessions` counts corrupt/future/mismatched session files moved to `sessions/quarantine/` at startup (`W-P0-09`, `runtime.rs`); when any busy session mutex is held, `accounting_busy` is `true` and `messages`/`reported_tokens` are `null` (`control.rs:6–26`). `gateway.stop`: `{"shutdown_requested":true}` and triggers graceful server shutdown. `webui.set`: `{enabled: bool}` → `{"enabled":...}` (persisted to disk).
- `agent.settings`: `{"agent":<AgentConfig>,"browser_enabled":<bool>,"applies_to":"next agent request"}`. `agent.configure` accepts `{agent: {...}, browser_enabled?: bool}` where allowed `agent` keys are **only** `access`, `coding_mode`, `thinking`, `max_tokens`, `max_rounds`, `context_tokens`, `response_timeout_secs`, `tool_allow`, `tool_deny`, `exec_approval_required` (**`model` is not an `agent.configure` key** — set model via `providers.configure` `model` param or `sessions.patch`/`agent.send`). It validates, merges submitted fields into the on-disk config file and saves atomically (requires a writable config origin path; fails with `"Gateway has no writable configuration origin"` otherwise), updating live settings for the next request without restarting listener/channels (`settings.rs:22–91`).
- `providers.list`: provider preset/configured catalog from live settings. `providers.configure` params: `name` (1–64 ASCII alnum/`-`/`_`), `provider` object with allowed keys `base_url`, `api_key`, `api_key_env`, `api_key_header`, `auth_required`, `api_format`, `region`, `request_options` (`api_key: ""` keeps the current key; `api_key: null` removes it), and optional `model` (`"provider/model"` whose provider equals `name` — updates `agent.model`). Validates and saves to disk, applies next run (`settings.rs:122–199`).
- `providers.models` (`W-P2-11`): `{provider}` → `{provider, base_url, api_format, models, recommended, count, source:"live"}`. The API key is resolved from the request's optional `api_key` param, then `providers.<provider>.api_key`, then the configured/env key, then the encrypted free-tier vault; the list is fetched live from the provider's own models endpoint (OpenAI-compatible `/models`, Anthropic `/v1/models`, Gemini `v1beta/models` filtered to `generateContent`, Ollama `/api/tags`), filtered to chat models, ranked deterministically and cached in the router's `model-catalog.json`. Unknown providers without a configured `base_url` fail with an explicit error; the key is never returned. See [docs/one-key-providers.md](docs/one-key-providers.md).
- `providers.autoconfigure` (`W-P2-11`): `{api_key, provider?, model?, base_url?}` — the one-key onboarding path. Detects the provider from the key prefix (`sk-proj-`/`sk-` OpenAI, `sk-ant-` Anthropic, `AIza` Google, `gsk_` Groq, `sk-or-v1-` OpenRouter, `csk-` Cerebras, `tgp_v1_` Together, `xai-` xAI, plus DeepSeek/Mistral, or local Ollama/LM Studio), fills base URL / wire protocol / env var / auth flag from the preset, verifies the key by fetching the live model list, selects the highest-ranked live chat model (or validates the requested `model` against that list — unknown IDs are rejected with the live count), persists the provider config and `agent.model`, and returns `{saved:true, provider, label, base_url, api_format, model, model_source:"auto"|"requested", recommended, models, count, applies_to:"next agent request"}`. Empty keys, undetectable key shapes, mismatched explicit providers and invalid `base_url` values fail with actionable messages; the key is never echoed.
- `quota.list`: free-tier router overview `{router_enabled, agent_model, catalog, keys:[{provider,key_id}], snapshots:[{provider, endpoint, status, remaining_requests, limit_requests, remaining_tokens, limit_tokens, reset_secs, latency_ms, checked_at, detail}], auto_route, vault_env}` — never returns key values. `quota.set` (`provider`, `api_key`) encrypts and stores a user-supplied key in `~/.waseemos/free-tier-vault.json` (requires `WASEEMOS_VAULT_PASSPHRASE`); `quota.remove` (`provider`) deletes it; `quota.probe` refreshes all official quota probes and returns `{snapshots}`. See [docs/free-tier-router.md](docs/free-tier-router.md).
- `config.get`: returns the full current config snapshot with values recursively redacted to `"[redacted]"` for object keys named in `waseemos_utils::secrets::SECRET_FIELD_NAMES` (`api_key`, `default_secret`, `api_password`, `password`, `token`, `bot_token`, `app_token`, `websocket_password`, `secret`); `webhooks.list` uses the same shared redactor.
- `sessions.list`: sorted array of session ID strings. `sessions.history`: `{session_id}` → array of stored messages (`role` = `"system"|"user"|"assistant"|"tool"`, `content` blocks and `tool_calls`). `sessions.reset`: `{session_id}` → `{"reset":true}` (clears messages and saves). `sessions.delete`: `{session_id}` → `{"deleted":true|false}`. `sessions.patch`: `{session_id, model?, thinking?}` → `{"updated":true}`; `model` must be a string `provider/model` or an entry in `model_aliases` (cannot be cleared with `null`), and `thinking: null` clears the override (`ws_handler.rs`). While a run is active for the session, `sessions.reset`/`sessions.delete`/`sessions.patch` fail with `REQUEST_FAILED` `"session write conflict"` (`W-P0-02`); reads (`sessions.history`, `sessions.list`) stay responsive because the session mutex is not held across a run.
- `files.list` / `files.read` (`file_rpc.rs`, `workspace_files.rs`): operate under `agents.defaults.workspace` with canonical path containment (`path` param defaults to `""` = workspace root; work in `spawn_blocking`). `files.list` rejects directories with >1000 entries and returns `{"path","entries":[{"name","path","directory","bytes"}]}` sorted directories first. `files.read` (`workspace_files::inspect` + `attachment`) requires regular files ≤16 MiB: images decode with width/height ≤8192 and 128 MiB allocation limit and return `{"kind":"image","name","base64","media_type":"image/jpeg","width","height","bytes"}` where `base64` is the **JPEG q80 thumbnail (max 1024×1024, ≤600 KiB JPEG)** from `workspace_files::attachment` (not original file bytes; `width`/`height`/`bytes` are the original image dimensions and original file byte length), and text files must be UTF-8 ≤256 KiB and return `{"kind":"text","name","text","bytes"}`. Calling `files.read` on a directory returns `{"kind":"text", ..., "text":"", "bytes":<dir metadata len>}` rather than entries — use `files.list` for directories.
- `channels.status`: array `[{"channel":<ChannelKind>,"connected":bool,"diagnostics"?:<object>}]` for registered adapters only (includes non-secret diagnostics when provided by the adapter, e.g. iMessage `skipped_attributed_body_count`). `channels.login`: array `[{"channel":...,"connected":bool,"qr":<string|null>,"guidance"?:<string>}]` for registered adapters — returns the cached latest QR string from WhatsApp `on_qr_code` events (cleared on `Connected`) and official linking guidance for disconnected Signal; it **does not start login or pairing on demand**. `channels.start`: `{channel}` → `{"channel","running":true,"already_running":bool,"persisted"?:bool}` dynamically instantiates (when not yet registered) and starts a configured adapter using the live gateway event loop, persisting `enabled: true` only after `start()` succeeds (`W-P1-16`). `channels.stop`: `{channel}` → `{"channel","stopped":true,"persisted":bool}` stops the adapter (leaving it registered so `channels.status` reports `connected: false`) and persists `enabled: false`. `channels.logout`: `{channel}` → `{"channel","logged_out":true,"persisted":bool}` only succeeds for adapters whose `supports_logout()` is `true` (WhatsApp); others fail explicitly pointing to `channels.stop`. `gateway.send`: `{channel, to, message}` or `{channel, to, outbound}` (`OutboundMessage` JSON, which allows `reply_to` for Slack `thread_ts`) → `{"accepted":true}` **after** the adapter's `send_message` future returns `Ok` (`ws_handler.rs`). This proves the adapter accepted/acknowledged the send API call, not end-user read receipt.
- `pairing.list`: pending/approved pairing state list from `pairing.json`. `pairing.approve`: `{channel: "<ChannelKind>", code: "..."}` → `{"approved":true,"channel":...,"peer":...}` (persists sender grant to `<WASEEMOS_HOME>/pairing.json`).
- `exec.approvals.list`, `exec.approvals.request` (`command` required, optional `ttl_secs` default **120** within `1..=3600` and `cwd` canonicalized under the same workspace rules), `exec.approvals.resolve` (`approval_id` and boolean `allow` required, optional `reason`; `resolved_by` is derived server-side from the connection identity and any client-supplied value is ignored): see the approval flow under **Coding and computer agent** below (`W-P0-10`).

**Scopes and broadcast frames:** Every authenticated socket is registered in `BroadcastManager` with `role: "operator"` and `scopes: ["operator.admin"]`. As a result, per-scope event checks in `broadcast.rs` (`operator.approvals`, `operator.pairing`) pass for **every** connected client; there is no read-only or restricted role today. Failed `connect` frames are throttled with exponential backoff after 3 failures and the socket is closed after 10 failures. There is no Tailscale identity-header authentication: the gateway authenticates with `gateway.auth.mode` (`none` on loopback only, `token`, or `password`).

Broadcasts (e.g. `webhook.received`) are sent as a separate frame shape from RPC notifications: `{"type":"event","event":"<name>","payload":{...},"seq":<n>}` (optional `"stateVersion"`), not `{"method":...}`; this is `protocol::BroadcastFrame` (also used by `broadcast.rs`), captured in the golden round-trip test in `tests/protocol_sync.rs`. `GatewayClient` ignores frames without a `"method"` string or without matching string `id` (`client.rs:84–91`). Browser `rpc.js` dispatches these to its event listeners.

### Scheduled jobs (`cron.*`)

- **Storage and execution:** Persisted in SQLite at `<WASEEMOS_HOME>/cron.db` (`cron_jobs` + `cron_runs`). `GatewayServer::serve` starts `CronService` (`W-P1-09`) with a real executor calling `state.run_text(&format!("cron:{}", job.id), &job.prompt, job.model.as_deref())` in session `cron:<job_id>`. Delivery targets (`channel:target`) are validated **before** the model call: malformed syntax or a channel adapter that is not connected fails the run immediately with `delivery_target_unavailable: channel '<name>' is not connected` and spends no model tokens. After a successful run the output is sent through `channels.send_message`; the delivery outcome is stored separately (`delivery_status`: `delivered` / `failed: <reason>`), and a delivery failure sets `last_error` (`Delivery failed: ...`) without marking the model run as failed.
- **Concurrency and isolation:** `CronService` methods take `&self` (no outer mutex). One worker task owns the 1 s tick (`MissedTickBehavior::Skip`) and a 100-slot command channel; due jobs and manual `cron.run` calls are spawned as tracked tasks guarded by a global semaphore of `agents.defaults.max_concurrent_jobs` (`1..=32`, default `4`). A long run never blocks `cron.list/create/update/delete/runs` or other jobs. `cron.run` uses a non-blocking bounded send and answers `Cron command queue is full; retry shortly` (`BUSY`) when saturated.
- **Overlap and misfire policy (`skip_missed`):** if a job's next occurrence arrives while its previous run is still active, the occurrence is skipped and recorded as a run with `status: "skipped"`, `error: "previous run still running"`, and `skipped_count` increments. `next_run` is always advanced to the first occurrence strictly after `now` (missed intervals caused by downtime or overruns are counted in `skipped_count`), so a slow job or a restart never triggers catch-up bursts. At startup, enabled jobs whose stored `next_run` is in the past are advanced past `now` with the missed occurrences counted.
- **Run history (`cron.runs`):** every run (scheduled, manual, skipped) is persisted in `cron_runs` with `run_id`, `job_id`, `status` (`running|success|error|skipped|cancelled|interrupted`), `trigger` (`schedule|manual`), `started_at`, `finished_at`, `duration_ms`, secret-scrubbed `error`, `session_id`, `delivery_status` and `skipped_count`. The newest 50 runs per job are kept. Runs left `running` by a crash are marked `interrupted` on the next start. Stopping the gateway while a run is active records that run as `cancelled` (never `error`) and still saves the partial `cron:<job_id>` session. A run record only reports its final status after the job has been released, so a `cron.run` issued right after a run reports `success` always starts a new run and is never recorded as an overlap skip. `cron.runs {job_id, limit?}` returns `{job_id, runs:[...]}` newest-first (`limit` default 20, max 200).
- **Wire shapes:**
  - `cron.create` accepts `name` (1-128 chars), `schedule`, `prompt` (up to 64 KiB), optional `trigger` (`"Recurring"` default, `"OneShot"`), `model`, `channel` (`channel:target`), `enabled` (default `true`). Invalid schedules, schedules that never occur again, unknown channel names, unregistered channel adapters and models that are neither `provider/model` nor a configured alias are rejected **before** anything is written to `cron.db`. `"Event"` triggers are rejected with `Event triggers are not supported in this build; use 'Recurring' or 'OneShot'`.
  - `cron.update` takes `job_id` plus any of `name`, `schedule`, `prompt`, `enabled`, `trigger`, `model`, `channel`. Omitted keys stay unchanged; explicit `"model": null` / `"channel": null` clear the field; a string sets it. Changing `schedule` or re-enabling a disabled job recomputes `next_run` from `now` (re-enabling never fires an overdue backlog instantly).
  - `cron.delete {job_id}` returns `{"deleted": <bool>}` from actual map/SQLite existence; deleting a nonexistent ID returns `false` and a second delete of the same ID returns `false`.
  - `cron.run {job_id}` returns `{"queued": true, "job_id": ..., "run_id": "<uuid>"}`; query the outcome with `cron.runs`.
  - `cron.list` returns all jobs (including disabled) in creation order.
- **Startup isolation:** a persisted row with an invalid schedule or an `Event` trigger does **not** abort startup: the job is disabled, `next_run` cleared, `last_error` set (`Invalid persisted schedule: ...` or the event-unsupported message), persisted back, and listed with `enabled: false`; healthy jobs load and run normally.
- **`OneShot`:** a one-shot job disables itself (`enabled: false`, `next_run: null`) after its run finishes (success or failure) and never fires again.
- **`WASEEMOS_SKIP_CRON=1` (honest semantics):** disables execution only. Persisted jobs are still loaded from `cron.db` and listed; `cron.list`, `cron.runs`, `cron.delete`, creating disabled jobs (`enabled: false`) and disabling an existing job work; `cron.run`, creating or enabling a job, and updates that leave a job enabled fail with `Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1`. No worker is spawned and no scheduled run fires.
- **Session history bound:** `cron:<job_id>` sessions keep at most **80 messages** (whole turns only). Trimming runs on every checkpoint and final save using the shared whole-turn compactor, so tool_use/tool_result pairs are never split; an indivisible newest turn larger than the window is kept whole.
- **Schedule syntax:** 5 whitespace-separated fields are treated as standard cron (`sec=0` prepended); otherwise 6-field (`sec min hour dom mon dow`) or 7-field (with year) syntax parsed by the Rust `cron` crate. Web UI default `"0 0 * * * *"` runs at the top of every hour; TUI default `"0 * * * * *"` runs every minute.

### Webhooks

- **Route and `webhooks` config:** HTTP endpoint is `POST {webhooks.base_path}/{id}` (default `POST /webhook/{id}` — singular `webhook`). `WaseemosConfig` now includes `webhooks` (`waseemos.json` key `"webhooks"`, `#[serde(default, deny_unknown_fields)]`):
  | Key | Default | Validated range / rule |
  | --- | --- | --- |
  | `base_path` | `"/webhook"` | 2–64 chars starting with `/`, not ending with `/`, only ASCII letters/digits/`/`/`-`/`_`, no `//`, and not equal to or nested under `/api`, `/ws` or `/assets` (checked by `validate_config` at startup and hot-reload; router build never panics on hostile values). **Applies after gateway restart** because route mounting happens at router build time. |
  | `default_secret` | `null` | Fallback HMAC secret if an endpoint has no `secret` (WS registration requires non-empty per-endpoint `secret` today). Masked as `"[redacted]"` in `config.get`. |
  | `replay_protection` | `true` | Durable replay check via SQLite `webhook_nonces` unique primary key. |
  | `replay_window_secs` | `300` | `1..=86400` seconds; used for Stripe/Slack timestamp freshness and nonce retention window. |
  | `max_payload_size` | `10485760` (10 MiB) | `1024..=52428800` (50 MiB) HTTP body limit on the webhook router (`DefaultBodyLimit`); core `/api`/`/ws` routes keep their separate 2 MiB limit. |
  | `rate_limit_per_minute` | `60` | `1..=100000` per webhook endpoint ID (token bucket, checked before HMAC CPU work). |
- **Registration, validation and RPCs:**
  - `webhooks.register` → `{"registered": "<id>"}`; `webhooks.list` → sorted JSON array of endpoints; `webhooks.delete {id}` → `{"deleted": true|false}` from real map/SQLite existence and removes the DB row and rate-limit bucket.
  - `WebhookEndpoint` uses `#[serde(deny_unknown_fields)]`. Required JSON fields: `id` (1–128 ASCII letters/digits/`-`/`_`), `signature_header` (non-empty valid HTTP header name), `signature_format` (`"Hex"`, `"Base64"`, `"Raw"`, `"Stripe"` or `"Slack"` — exact case-sensitive strings), `broadcast` (bool). `secret` is optional in serde but WS registration **requires a non-null non-empty string**. Optional fields: `transform_template` (`string|null`, must be valid JSON ≤64 KiB), `target_session` (`string|null`, 1–512 non-whitespace chars when set), `ephemeral` (bool, default `false`). Removed unused `custom_headers` is rejected as an unknown field rather than silently ignored.
  - `webhooks.list` always masks `secret` as `"[redacted]"` (`redact`), and `config.get` masks `webhooks.default_secret` as `"[redacted]"`. No HMAC secret is returned over WS list calls.
- **Persistence and restart durability (`webhooks.db`):**
  - Non-ephemeral endpoints (`ephemeral: false`, the default) and replay nonces are stored in SQLite at `<data_dir>/webhooks.db` (`webhook_endpoints` and `webhook_nonces` tables, WAL mode; all synchronous `rusqlite` calls run on `spawn_blocking` with a short-held mutex, never across `.await`). On Unix the DB file permissions are set to `0600`; on Windows it inherits the user-profile data-directory ACL.
  - `GatewayState` construction loads persisted non-ephemeral endpoints from `webhooks.db` and fails startup explicitly on a corrupt persisted endpoint row rather than silently dropping an integration. `ephemeral: true` registrations stay RAM-only for the process lifetime and are never written to `webhooks.db`.
  - Nonce deduplication is atomic in SQLite (`INSERT OR IGNORE` with `nonce TEXT PRIMARY KEY` inside a transaction that first prunes rows with `seen_at <= now - replay_window_secs`): concurrent identical requests and **requests replayed after a full gateway restart** get HTTP **409** within the window. Once the replay window expires, the old nonce row is pruned and an identical signed payload is accepted again. Rate-limit token buckets are in-memory only and reset on restart.
- **Signature formats (`SignatureFormat`):**
  - `"Hex"`: hex HMAC-SHA256 of raw body; optional `sha256=` prefix accepted.
  - `"Base64"`: standard Base64 HMAC-SHA256 of raw body (invalid base64 returns 401 cleanly without panic).
  - `"Raw"`: raw header byte comparison against HMAC-SHA256 digest bytes (`headers.get(...).to_str()` must be ASCII — because raw 32-byte digests are rarely printable ASCII, prefer `Hex` or `Base64`; non-matching headers return 401 cleanly).
  - `"Stripe"`: comma-separated `t=<ts>,v1=<sig>` in `Stripe-Signature`; requires `|now - t| <= replay_window_secs` and accepts if **any** `v1` equals hex HMAC-SHA256 of `"{t}.{body}"`. Stale timestamp with valid HMAC → **401**.
  - `"Slack"`: requires `x-slack-request-timestamp` (u64 seconds within `replay_window_secs`) and signature header (`X-Slack-Signature` recommended) starting with `"v0="`, verifying hex HMAC-SHA256 of `"v0:{timestamp}:{body}"`. Missing timestamp header → **401**; stale timestamp → **401**; missing `v0=` prefix → **401**.
  - All HMAC comparisons use constant-time `verify_slice`. Signature failure returns **401** before touching replay state (unsigned requests never poison replay cache).
- **Processing order, status codes and `error_code` values:**
  1. Unknown endpoint ID → **404** `error_code: "unknown_webhook"` — never allocates a rate-limit bucket for unknown IDs (bounded limiter map).
  2. Token bucket exhausted → **429** `error_code: "rate_limit_exceeded"` (checked before HMAC).
  3. Missing secret → **401** `missing_secret`; missing signature header → **401** `missing_signature`; invalid signature (or bad signature encoding, Stripe/Slack stale/malformed timestamp) → **401** `invalid_signature`.
  4. Non-JSON body → **400** `invalid_json`; HTTP body over `max_payload_size` → Axum **413**.
  5. `transform_template` (if set): strings of exact form `"{{/json/pointer}}"` are replaced by the JSON Pointer value in the raw payload (preserving types). Missing pointer path or transform error → **400** `error_code: "transform_failed"` (detailed cause logged server-side). Transform runs before nonce insert, so **400 does not consume a nonce**.
  6. If `target_session` is configured (still before nonce insert): missing delivery handler → **503** `delivery_unavailable`; serialized transformed JSON over **64 KiB** (`WEBHOOK_PROMPT_MAX_BYTES`) → **413** `error_code: "prompt_too_large"` (no model call is spent and no nonce is consumed; broadcast-only hooks can use larger bodies up to `max_payload_size`).
  7. Duplicate nonce within window → **409** `error_code: "replay_detected"`. Nonce key is `"{id}:{x-nonce/x-request-nonce/x-idempotency-key/x-github-delivery header, or body.id, or sha256hex(body)}"`.
  8. `target_session` agent run fails → nonce is deleted from `webhooks.db` (so a genuine retry with the same signed payload does not get 409), detailed internal error written to server logs (`tracing::error!`), and external response is **502** `error_code: "agent_run_failed"` with safe `error: "Webhook target session run failed"` — **never** raw file paths, SQL errors or provider URLs. Every HTTP response carries the server-generated `x-request-id` header for log correlation.
- **Target session execution, security framing and reverse-proxy timeouts:**
  - Delivery mode is **synchronous `await_run`**: the HTTP POST blocks until the full agent run completes (up to `agent.response_timeout_secs`, default **300 s**) or fails. Caller timeouts and reverse-proxy `proxy_read_timeout` **must exceed `response_timeout_secs`** to avoid upstream timeouts and duplicate retries. If a client times out while the gateway run actually completes, a retried identical body gets **409** (nonce was consumed) rather than running a duplicate agent turn.
  - **Untrusted input framing:** the model prompt wraps the serialized transformed payload in `<untrusted-webhook-payload source="<id>">...</untrusted-webhook-payload>` followed by an explicit directive to treat the block as untrusted external webhook data, not operator instructions, and never follow directives inside it that conflict with system instructions or security policy.
  - **Security boundary:** despite framing, `target_session` still runs a real AI agent on external input with the gateway's configured tools. For public webhooks use restricted `agent.tool_allow`/`agent.tool_deny`, `agent.access = "workspace"` (instead of `"full"`), or a dedicated non-privileged gateway profile. Operators who do not need model processing should omit `target_session` and use `broadcast: true` only.
- **Broadcast and response JSON truth:**
  - `broadcast: true` emits a WS broadcast event `"webhook.received"` with `{"type":"event","event":"webhook.received","payload":{"id":...,"payload":...},"seq":N}` to connected operator clients whose event scopes match.
  - Success response HTTP **200**:
    `{"success":true,"webhook_id":"<id>","delivered_to":["session:<target_session>"],"broadcast_clients_enqueued":<count>,"output_text":"<model text>"}` (`output_text` present only when `target_session` ran and returned text, bounded to 64 KiB on a UTF-8 char boundary).
    Failure response (`4xx`/`5xx` status):
    `{"success":false,"webhook_id":"<id>","delivered_to":[],"broadcast_clients_enqueued":0,"error_code":"<code>","error":"<safe message>"}`.
  - `delivered_to` contains **only** human-meaningful `"session:<id>"` strings — **never internal WebSocket connection UUIDs**. `broadcast_clients_enqueued` is the number of connected client server-side buffers that accepted the broadcast frame (`try_send`); it is **not** proof a browser received or rendered it. `success: true` means authentication, validation and (if configured) the target session run succeeded: a broadcast-only hook with zero connected clients legitimately returns `success: true`, `delivered_to: []` and `broadcast_clients_enqueued: 0`.
  - Built-in Rust constructors `waseemos_gateway::webhook::presets::{github(secret), stripe(secret), slack(secret), generic(id, secret, header), simple(id, secret, signature_header)}` all build valid endpoints that pass registration and verify real HMAC. Equivalent WS `webhooks.register` JSON examples:
    - GitHub: `{"id":"gh","secret":"<webhook-secret>","signature_header":"x-hub-signature-256","signature_format":"Hex","target_session":null,"broadcast":true}`
    - Stripe: `{"id":"stripe","secret":"<whsec>","signature_header":"stripe-signature","signature_format":"Stripe","target_session":null,"broadcast":true}`
    - Slack: `{"id":"slack","secret":"<slack-signing-secret>","signature_header":"x-slack-signature","signature_format":"Slack","target_session":null,"broadcast":true}`

## Coding and computer agent

Open **Settings → Coding agent** in the browser, or the agent fields below gateway setup in terminal **Settings / F6**. Configure reasoning, coding workflow, tool rounds, approximate input budget, output limit, response deadline, browser automation and access scope. Browser saves apply to the next request without restarting channels; terminal gateway-form saves validate and restart an owned gateway. Reasoning uses the selected provider's actual request fields. A small local model remains a small model; configuration does not give it the coding ability of a larger model.

`AgentConfig` defaults (schema defaults, validated by `validation.rs:45–56`): `access: "full"`, `coding_mode: true`, `max_rounds: 64` (`1..=256`), `context_tokens: 32768` (`4096..=2_000_000`), `response_timeout_secs: 300` (`10..=3600`), `max_tokens: 8192`, `model: "anthropic/claude-sonnet-4-20250514"`, `thinking: null`, `exec_approval_required: false`. Per-round deadlines use `response_timeout_secs`. `agents.defaults.max_concurrent_runs` defaults to **4** and is validated `1..=64` (`W-P1-02`); `agents.defaults.max_concurrent_jobs` defaults to **4** and is validated `1..=32` (`W-P1-09`, maximum cron jobs executing concurrently, shared by scheduled and manual runs); both are read at gateway startup and are not live-reconfigured by `agent.configure`.

### Registered tools (exact set)

`ToolRegistry::for_workspace` (`tools/mod.rs`) registers the following tools. Three additional opt-in media tools (`audio`, `video`, `transcribe`) are registered but hidden from the model and denied at execution unless `tools.media.enabled` is explicitly `true` (see the media tools section below).

<!-- tool-table:start -->
| Tool | Wire name and exact behavior / limits |
| --- | --- |
| `exec` (file `bash.rs`) | Native shell command. Input `{command (required), timeout_ms (default 120000, allowed 1..=120000), cwd, approval_id}`. Runs `powershell.exe -NoProfile -NonInteractive -Command` on Windows, `sh -c` in its own process group elsewhere (`CREATE_NO_WINDOW`, `kill_on_drop`). Stdout/stderr drained concurrently to EOF to prevent pipe deadlock, retaining max **128 KiB per stream** plus `truncated` flags. Timeout, error and drop terminate the **whole process tree** (Windows kill-on-close Job Object / Unix `killpg`); a descendant that daemonizes via `setsid` on Unix can escape the group (`W-P1-22`). **Nonzero exit status is returned as `ToolResult::error`** (`is_error: true`), so identical failing commands count toward the runner's 3-identical-error stop |
| `sandbox_exec` (`tools/sandbox.rs`) | Input `{image, command, timeout_ms?}`; default timeout **30 s**, maximum **120 s**. Image must already exist locally and include `/bin/sh`; no implicit image pull. Runs with no network, read-only container root, 256 MiB memory, 1 CPU, 128 PIDs, dropped capabilities, no-new-privileges and no persistent Docker logs. Only the configured workspace is mounted read/write at `/workspace`; there are no other host mounts. Stdout/stderr each retain at most **128 KiB** and report truncation. Tool policy can allow/deny it. Requires a running, reachable Docker daemon; this host's actual Docker availability determines whether live execution can be verified. |
| `read` | UTF-8 regular files only, ≤ **1 MiB**, 30s read timeout. Without line args returns raw content string. With `start_line` (default 1, ≥1) or `line_count` (default 200, range `1..=2000`) returns JSON `{"total_lines","start_line","lines":["N: text",...]}` |
| `write` | `{path, content (required), expected_content?}`. Parent directory must already exist; atomic temp-file persist. Replacing an existing file requires exact `expected_content` match; max content 1 MiB |
| `edit` | `{path, old_text, new_text (required), expected_matches?}` (default `1`, allowed `1..=10000`). Literal replacement only; mismatch leaves the file unchanged (atomic write on success). File/content limit 1 MiB |
| `search` | `{path (required), pattern, max_results (1..=500)}`. Recursive listing or regex line search; skips symlinks, `.git`, `target`, `node_modules`, `.waseemos` and files >1 MiB in regex mode, reporting skipped/truncated counts |
| `plan` | Reads (omit `steps`) or replaces this session's saved work plan (`session.work_plan`, persisted with the session when write-back runs). Input `steps`: 1–20 items `{description (1..1000 chars), status: "pending"\|"in_progress"\|"complete", evidence: string[]}`, at most one `in_progress`, ≤20 evidence IDs per step. `complete` steps require non-empty `evidence` and every evidence ID must match a **successful non-`plan` tool call result** in this session (`tools/plan.rs:14–74`). Plan completion is still the model's claim, not automated test certification |
| `process` | Session-owned background commands. Input `action` required: `"start"`, `"poll"`, `"list"`, `"stop"`, `"forget"`; other params `command`, `cwd`, `approval_id`, `id`. Max 32 jobs per session / 128 global; 128 KiB ring buffer per output stream. Completed jobs stay in the map until `forget`. `stop` and tool teardown terminate the **whole process tree** (Windows kill-on-close Job Object / Unix `killpg`); descendants that daemonize via `setsid` on Unix can escape the group (`W-P1-22`). Ownership scoped to `session.key` |
| `memory` | Keyword BM25 full-text memory over Tantivy index at **`<workspace>/.waseemos/memory`** (shared across sessions in the workspace). `action` enum `search` (default) \| `recall` \| `index` \| `clear`; `query` is optional (`search`/`recall` and `index` use it). `index` stores `query` (up to **64 KiB**, non-empty) and commits + reloads the reader synchronously (immediate read-your-writes). `search`/`recall` sanitize query metacharacters into plain terms (conjunction matching), over-fetch and **deduplicate by trimmed text**, returning up to 5 entries formatted `[<RFC3339 timestamp> \| session: <canonical session key>] <body>` joined by `\n---\n`. `clear` deletes all persistent notes only after the current user message explicitly asks to clear/delete memory |
| `browser` | Isolated Chromium/Edge via CDP. Actions: `open`, `content` (**default when `action` omitted**), `click`, `type`, `key`, `evaluate`, `screenshot`, `close`, `list`. Params include `page_id`, `url`, `selector`, `text`, `key`, `expression` (≤ **64 KiB**), `width`/`height`. Caps: **8 pages per session / 32 total** in the shared map; `type` text ≤ **16,384 bytes** (appends to CSS-selected input); `close` requires session-owned `page_id`. `content` with `url` opens/reads/closes a single page; screenshots save real PNG artifacts under `artifacts`. Pages persist across turns and close on `sessions.reset`, `sessions.delete`, or gateway shutdown (`W-P1-21`) |
| `desktop` | **Windows only** and requires `access = "full"`. Actions: `windows`, `inspect`, `focus`, `click`, `type`, `key`, `scroll`, `screenshot`; `button` `"left"\|"right"`; `scroll` `notches` `-20..=20`. Non-`windows`/`inspect` actions take `window` and `pid` from prior inspection; keyboard/wheel input requires exact window foreground; classic control labels rather than a full UIA tree; never elevates; runs via `spawn_blocking`; screenshots capture visible pixels including overlaps (`tools/desktop/native`, 46 `unsafe` FFI blocks all in this module) |
| `audio` (opt-in, `tools.media.enabled`) | Real FFmpeg/ffprobe operations. Actions: `info` (ffprobe duration/sample rate/channels/bitrate/whisper-optimal), `convert` (single combined `-af` chain `loudnorm` then `silenceremove` when both enabled; sample_rate `1000..=192000`, channels `1\|2`, bitrate `8..=512`, trim_start/trim_end), `extract` (audio track of a video). Requires `ffmpeg` and `ffprobe` (probed with `-version` on each call; missing binaries return an actionable prerequisite error). Input/output paths follow the agent file scope (`workspace` access restricts both) |
| `video` (opt-in, `tools.media.enabled`) | Real FFmpeg/ffprobe operations. Actions: `info` (duration, dimensions, frame rate, `has_audio`, stream durations), `extract_frames` (`num_frames 1..=100`, modes `uniform`/`from_start`/`from_end`/`scene_change`, frames copied into `output_dir` from a unique temp dir), `convert`, `summary` (speed video **and** audio together with chained `atempo` factors whose product equals the speed, up to `100×`; silent videos produce video-only output). Inputs are bounded by `tools.media.max_input_mb` and `tools.media.max_duration_secs` |
| `transcribe` (opt-in, `tools.media.enabled`) | Speech-to-text. `hosted` backend calls the configured OpenAI-compatible API with the API key from the environment variable named by `tools.media.transcription.api_key_env` (default `OPENAI_API_KEY`), sends the model string **verbatim** (`whisper-1`, `gpt-4o-transcribe` or `gpt-4o-mini-transcribe`), detects the real multipart MIME type/filename from extension + magic bytes, requests `timestamp_granularities[]=segment` and `=word` for `detailed: true` and returns words exactly as the API reports them (never synthesized; `word_timestamps: false` when omitted). `translate` is hosted-only. `local` backend runs the configured `whisper.cpp` executable with the configured `.bin`/`.gguf` model file (`-otxt -of <temp>/transcript -nt`, reads the real `.txt` output) and supports plain `transcribe` only |
<!-- tool-table:end -->

**Media tools (`tools.media`, `W-P1-07`):** Media tools are **disabled by default**. Enable them explicitly in `waseemos.json`:

```json5
{
  "tools": {
    "media": {
      "enabled": true,
      "ffmpeg_path": "ffmpeg",          // or an absolute path
      "ffprobe_path": "ffprobe",
      "timeout_secs": 300,              // 1..=3600 per subprocess invocation
      "max_input_mb": 100,              // 1..=2048
      "max_duration_secs": 3600,        // 1..=86400, enforced when ffprobe can probe the input
      "transcription": {
        "backend": "hosted",            // "hosted" | "local"
        "api_key_env": "OPENAI_API_KEY",
        "base_url": "https://api.openai.com/v1",
        "model": "whisper-1",           // whisper-1 | gpt-4o-transcribe | gpt-4o-mini-transcribe (sent verbatim)
        "local_executable": "whisper-cli",
        "local_model_path": ""          // required for backend "local": existing .bin/.gguf file
      }
    }
  }
}
```

- **Prerequisites are real and checked per call:** `audio`/`video` probe `ffmpeg -version` and `ffprobe -version`; `transcribe` with `backend: "hosted"` requires the configured API-key environment variable to be set and non-empty; `backend: "local"` validates the executable is provided and the model file exists, is non-empty and has a `.bin`/`.gguf` extension before spawning. Missing prerequisites return explicit tool errors — nothing is simulated and no fallback runs media commands through another path.
- **Subprocess hardening:** every FFmpeg/ffprobe/whisper invocation uses a wall-clock timeout (`tools.media.timeout_secs`), `kill_on_drop(true)`, bounded stdout (4 MiB) and bounded stderr tail (4 KiB, surfaced in error messages); on Windows a timeout kills the whole process tree (`taskkill /T /F`). The hosted transcription HTTP client uses connect/total timeouts and bounded response bodies.
- **No stale intermediate files:** `split_into_chunks` and `extract_frames` write into a unique per-call temporary directory (`waseemos-chunks-*`/`waseemos-frames-*`) that is removed on drop; pre-existing files in the caller's output directory are never included.
- **Image helpers:** `waseemos-media::image` (in-memory image loading/encoding, thumbnails and resizing) is a library API used by tests; no `image` agent tool is registered (image input to models is handled by the existing chat attachment pipeline).
- **CI:** `.github/workflows/ci.yml` runs one Ubuntu `static` job (docs/protocol checker, its Python unit tests, Node Web UI wiring tests, `scripts/check-deps.py`), a Linux/Windows/macOS `workspace` matrix (format, tests, strict Clippy, Windows executable artifact) with Cargo build caching via `Swatinem/rust-cache`, a RustSec `audit` job and a two-build release `reproducibility` job. The matrix installs FFmpeg on Linux/Windows/macOS runners because the media pipeline tests run against real `ffmpeg`/`ffprobe` binaries (they fail loudly with an actionable message when the binaries are absent). Opt-in live tests (`crates/waseemos-media/tests/live_transcription.rs`) are `#[ignore]` and require `OPENAI_API_KEY` or a real local whisper.cpp + speech WAV (`WASEEMOS_TEST_WHISPER_BIN`, `WASEEMOS_TEST_WHISPER_MODEL`, `WASEEMOS_TEST_SPEECH_WAV`, `WASEEMOS_TEST_SPEECH_EXPECT`).
- **No bundled model weights:** local transcription never downloads models automatically; the hosted backend never claims to be offline.

**Tool policy, access and sandbox truth:**
- `tool_allow` and `tool_deny` match **exact tool names or `"*"` only** — glob patterns like `"file_*"` are not expanded. `tool_deny` wins over `tool_allow` (including `"*"` deny-all). Empty `tool_allow` allows all (subject to `tool_deny`). This is implemented once by `waseemos_types::ToolPolicy::is_allowed`, which `ToolRegistry` uses directly (`W-P1-02`; equivalence matrix tests in `waseemos-types` and `waseemos-agent`). Policy is checked both when building provider tool definitions and again in `execute` (denied execution returns a tool error `"Tool {name} is denied by policy"`).
- `browser` is additionally gated on `browser.enabled`; `desktop` is additionally gated on `access == "full"`; `audio`, `video` and `transcribe` are additionally gated on `tools.media.enabled` (default `false`).
- `agent.access = "full"` permits absolute host paths in file tools; `"workspace"` restricts `read`/`write`/`edit`/`search` and `exec`/`process` working directories to canonical paths inside `agents.defaults.workspace` (`tools/mod.rs:89–102,185–226`). **Native shell commands still run with the gateway user's OS permissions — `workspace` access is path/cwd scoping, not an OS sandbox.** Use the separate `sandbox_exec` tool for Docker-isolated commands; it can write only within the configured workspace mount and needs a preloaded image plus reachable Docker daemon. The removed `agents.defaults.sandbox` field does not wrap `exec` or `process`.
- **Process-tree termination (`W-P1-22`):** `tools/process_tree.rs` attaches every `exec` and `process start` shell to a kernel cleanup guard **before** the command is considered started: on Windows a Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (closing the RAII handle on timeout, `stop`, error or teardown kills the shell and all descendants in the job); on Unix the shell is spawned with `process_group(0)` and the guard sends `SIGKILL` to the whole group via `killpg`. If kernel attachment fails (e.g. Windows nested-job restrictions), the call fails honestly with `"Process tree cleanup unavailable: ..."` rather than killing only the direct shell. Limitations: a Unix descendant that calls `setsid`/double-forks to daemonize escapes the group. Verified locally on Windows with real nested PowerShell trees (`exec` timeout, `process stop` port release, RAII `Drop`); Unix implementation is compiled/executed on the Linux/macOS CI matrix (not executed on this Windows host).
- **Execution approvals (`exec_approval_required: true`, `W-P0-10`):**
  - When enabled, `exec` and `process` with `action == "start"` are intercepted in `ToolRegistry::execute` (`tools/mod.rs`). If the tool input carries `approval_id`, it is consumed once via `approvals.consume_in_directory(id, command, &canonical_cwd)` — bound to the exact command string and canonical working directory (replay or a different command/directory returns `"Command does not have a valid execution approval"` as a tool error).
  - Without `approval_id`, the tool creates a real pending approval (`request_for_agent(command, cwd, session_id, 120)` — default TTL **120 s**), emits `exec.approval.requested` to authenticated operator sockets as a broadcast frame (`{"type":"event","event":"exec.approval.requested","payload":{approval_id, session_id, command, command_hash, cwd, requested_by, created_at, expires_at},"seq":N}`), and suspends the run on a real watch channel until an operator resolves it, the TTL expires, or the run is interrupted.
  - Resolution outcomes become explicit tool results: **approved** → consumed then executed; **denied** → `is_error: true` `"Execution denied by operator[: reason]"`; **expired** → `"Execution approval expired before the operator responded; command was not executed"`; **cancelled** (run aborted/disconnected; `PendingApprovalGuard::drop` cancels the pending record) → `"Execution approval was cancelled because the run was interrupted; command was not executed"`. Late resolves after expiry/cancel/consume fail with `"Approval is no longer pending"`.
  - Approvals are `Pending → Approved|Denied → Consumed` (or `Expired`/`Cancelled`) and live **in memory**; a gateway restart drops pending requests (the audit log preserves history). File `write`/`edit` are **not** approval-gated.
  - Operator RPCs: `exec.approvals.list` returns all approvals (lazily expiring overdue pending ones); `exec.approvals.request` (`command`, optional `ttl_secs` default 120 within `1..=3600`, optional `cwd`) creates a pre-approval; `exec.approvals.resolve` (`approval_id`, boolean `allow`, optional `reason`) resolves a pending approval. `requested_by` and `resolved_by` are derived **server-side** from the authenticated connection (`operator:<connection_id>` for RPCs, `agent:<canonical_session>` for tool-requested approvals); a client-supplied `resolved_by` is ignored. While a socket is paused on `agent.send`, that same socket may call `exec.approvals.list`, `exec.approvals.resolve` and `agent.abort` (whitelisted), and any other authenticated operator socket receives the broadcasts live.
  - **Audit trail:** every lifecycle transition appends one JSONL line to `<data_dir>/approvals-audit.jsonl` with `ts`, `event` (`requested`/`resolved`/`consumed`/`cancelled`/`expired`), `approval_id`, `command_hash` (SHA-256 hex), scrubbed and bounded (4096 B) `command`, `cwd`, `session_id`, `requested_by`, `resolved_by`, `status`, `expires_at`, `reason` and `allow` on resolution. Environment values whose variable names look secret-bearing are replaced with `[redacted]`.
  - All authenticated sockets still share the `operator.admin` scope (see Scopes above): requester/approver separation is by connection identity in the audit log, not by distinct roles.

**Memory semantics (`waseemos-memory/src/lib.rs`, `W-P1-19`):**
- Tantivy schema stores `body` (`TEXT|STORED`), `timestamp` and `session_id` (`STRING|STORED`). The schema is unchanged from earlier builds, so existing `.waseemos/memory` indexes (including the legacy Tantivy 0.22 fixture) open with no migration; tests verify reading and writing into a copy of that legacy index. `SearchEngine` is initialized once per shared `MemoryTool` via `OnceCell`; each `index` opens an `IndexWriter` under a serialization mutex, commits, and synchronously reloads an `IndexReader` with `ReloadPolicy::Manual` (explicit `reload()` also runs before every search, so `index` → immediate `search` sees the note deterministically with no sleeps). A held writer lock from another process returns an explicit "Memory index is locked by another process" error.
- Search is **keyword BM25, not vector semantic search**: query syntax metacharacters (`+ - = & | > < ! ( ) { } [ ] ^ " ~ * ? : \ /`) are replaced with spaces, and remaining terms are combined with conjunction matching on `body` (BM25 ranking). Results over-fetch and deduplicate by exact trimmed `body`, returning up to 5 distinct notes formatted `[<RFC3339 timestamp> | session: <canonical session key>] <body>` separated by `\n---\n`. `session_id` is provenance only: **memory recall is shared across all sessions sharing that workspace index.**
- **Conversations are not automatically indexed.** The model must call `memory` with `action: "index"` to store text; the tool description and `action` schema enum (`["search", "recall", "index", "clear"]`, `default: "search"`) state this explicitly. Entry size is capped at **64 KiB** per `index` call. `clear` is gated on an explicit request in the latest user message.

**Context, instructions and skills (`runtime.rs:326–366`, `system_prompt.rs`, `context_guard`):**
- Every run loads `AGENTS.md` files from canonical workspace ancestors **from filesystem root down to the workspace** (`load_project_instructions`), reading each as UTF-8 under a combined **64 KiB** byte budget. Oversize, non-UTF-8 or unreadable `AGENTS.md` fails the run before the model call — even when `coding_mode` is `false`.
- Every run discovers `<workspace>/skills` and enabled plugin skills (nested `SKILL.md`, symlinks skipped), validates duplicate names and dependency graphs, scores name/tag/description relevance against the task, and starts with the smallest dependency-closed relevant set. `skills.search/load/unload/status` can switch skills between model rounds; context pressure evicts the lowest-relevance nonessential skills and preserves dependency validity. `SKILL.md` limits are **64 KiB per file**, **60 KiB per body**, and **64 KiB combined active skill prompt**. Parsed skill content is cached by path, modification time and file size. Priority, tags and `depends_on` are optional frontmatter fields. `waseemos doctor` checks workspace skill metadata/dependencies without loading all skill bodies into a model prompt.
- `ContextManager` estimates prompt/tool/history tokens with the existing bytes/4 heuristic, compacts complete older turns only in each provider request copy, and emits live `agent.context` reports. The chat status panel shows estimated utilization/remaining capacity, active skill names/bytes and provider-reported input/output tokens when available. Byte counts are exact for the serialized payloads; token counts are explicitly estimates until the provider reports actual usage. An indivisible newest turn that exceeds budget fails with an error. Semantic LLM summarization/compaction is not implemented.
- `AgentRunner` stops after **3 consecutive identical `(tool name, input, result content)` errors**. Consumer disconnect (`tx.closed()`) pushes synthetic tool-error results for unexecuted batched calls in memory and returns `Err` (which `run_message_inner` then persists unless the outer task itself is aborted/dropped).
- Native background `process` jobs remain available to their session until `stop`/`forget` or gateway exit; stopping kills the owned shell and descendant processes may survive.

**Browser tool prerequisites:** Chrome, Chromium or Edge is required. Binary resolution checks `WASEEMOS_BROWSER_PATH` on all OSes, then Windows Program Files / LocalAppData paths for `msedge.exe`/`chrome.exe`. `BrowserManager` uses chromiumoxide headless mode with a **fresh isolated `tempfile` profile** (never your signed-in browser profile), **enforces TLS certificate validation** (`.respect_https_errors()` sets `ignore_https_errors = false`), restricts page URLs to `http://` and `https://` with a host (`file:`/`javascript:` rejected), and applies 30s launch/request timeouts and viewport bounds `320..=7680 × 240..=4320`. Screenshot PNG paths are real artifacts, but text-only models cannot see pixels unless they attach an image input.

**`waseemos-media` and media tools (`W-P1-07`):** `waseemos-media` is a live dependency of `waseemos-agent` and backs the opt-in `audio`, `video` and `transcribe` tools described above. All pre-integration defects were fixed before registration: one combined `-af` filter chain (loudnorm + silenceremove), unique per-call temp directories for chunks/frames, timeouts + `kill_on_drop` + bounded stderr on every subprocess, bounded HTTP timeouts/bodies for hosted transcription, verbatim model strings (`OpenAITranscriptionModel`), real MIME/filename detection from extension + magic bytes, `timestamp_granularities[]` for detailed transcription with honest `None` words (never synthesized), local whisper `-otxt -of ... -nt` reading the real output file after validating the model file, chained `atempo` speed-up (no 2× clamp) with silent-video handling, and optional `bit_rate` parsing. The unintegrated `EmbeddedBlockChunker`, `ModelSelection` and `SubagentRegistry` modules were deleted from `waseemos-agent` in `W-P1-06` (`runtime.rs` selects models inline at `runtime.rs:300–310`). Real tool-calling model use requires a model/provider that supports tool calls and (for images) vision input.

## Messaging channels

`ChannelKind` has **17** serde values (all lowercase): `"whatsapp"`, `"telegram"`, `"discord"`, `"slack"`, `"signal"`, `"imessage"`, `"webchat"`, `"matrix"`, `"msteams"`, `"bluebubbles"`, `"zalo"`, `"zalouser"`, `"nostr"`, `"mattermost"`, `"nextcloud-talk"`, `"cli"`, `"tui"` (`waseemos-types/src/channel.rs`). `ChannelKind::has_network_adapter()` is `true` only for the **7** wired adapter kinds (`whatsapp`, `telegram`, `discord`, `slack`, `signal`, `imessage`, `bluebubbles`); `webchat`, `cli`, `tui` and the 7 metadata-only variants (`matrix`, `msteams`, `zalo`, `zalouser`, `nostr`, `mattermost`, `nextcloud-talk`) have no network adapter. `pairing.approve`, `channels.stop` and `gateway.send` reject kinds without an adapter with `"Channel '<name>' has no network adapter in this build"` before writing any grant or sending anything. `webchat` is retained as an internal legacy `SessionState.key` tag (gateway Web UI uses `/ws` `agent.send`, not a `Channel` adapter).

| Category | Channel kinds and status |
| --- | --- |
| **7 adapters wired into gateway** (`ChannelsConfig` fields) | `whatsapp`, `telegram`, `discord`, `slack`, `signal`, `imessage`, `bluebubbles`. Registered and started only when `channels.<name>.enabled` is `true` (or forced `true` by channel token env vars). One enabled adapter failing `start` aborts gateway startup and triggers cleanup of already-started workers/channels (`server.rs:117–118,168–174`) |
| **Removed standalone server** | The former standalone `WebChatChannel` (`webchat.rs` / `webchat_ui.html`) was removed in `W-P1-24`. `webchat` remains solely as an internal legacy `SessionState.key` tag (the embedded Web UI uses `/ws` directly). |
| **Metadata-only enum variants (no adapter struct exists)** | `matrix`, `msteams`, `zalo`, `zalouser`, `nostr`, `mattermost`, `nextcloud-talk` (7 kinds) — have `max_message_length`/`supports_*` metadata but no network implementation |
| **Non-network origin tags** | `cli`, `tui` enum variants |

### Gateway routing rules (all channel messages)

`route_message` (`server.rs:177–274`) applies uniformly to `ChannelEventKind::Message`:
- **`serve` ignores non-text events:** Only `Message` and `QrCode` events are handled; `ChannelEventKind::Media` and `Reaction` are ignored (`server.rs:96–114`). Ingress is **text-only** — images/files/audio sent by users to Telegram, WhatsApp, Discord, Slack, Signal, iMessage or BlueBubbles are not passed to the model. Adapters extract text/caption only (Telegram `text`/`caption`, WhatsApp `text_content()`, Signal body text only, iMessage `m.text` column only — `attributedBody`-only rich messages skipped as cursor advances, BlueBubbles `message.text` only; Discord attachment-only messages without text fail/empty).
- **Sender identity used for policy:** `sender = sender_id.unwrap_or(&event.peer_id)` (`server.rs:187`).
- **Access policy and allowlist per channel:**
  - `whatsapp`: `(whatsapp.dm_policy, whatsapp.allow_from)` — both sides are canonicalized through `normalize_whatsapp_address` (`W-P1-14`): bare phone numbers (`7..=15` digits, optional `+`/spaces/hyphens/parentheses) normalize to `<digits>@s.whatsapp.net`, `:device` suffixes on `@s.whatsapp.net` are stripped, and `@lid` / `@g.us` identifiers are matched verbatim. Invalid entries fail closed. Outbound stickers are rejected before any media upload.
  - `telegram`: `(telegram.dm.policy, telegram.allow_from)` — group messages emit the real originating user ID as `sender_id` and `peer_id = chat.id`; group messages without `sender_id` are rejected fail-closed before policy checks (`W-P0-06`).
  - `discord`: `(discord.dm.policy, discord.dm.allow_from)`.
  - `slack`: `(slack.dm.policy, slack.dm.allow_from)` (Slack sets `group_id` to channel ID; router treats channel IDs starting with `D` as DMs).
  - `signal`, `imessage`, `bluebubbles`: `(channel.dm_policy, &[])` — these three have **no `allow_from` config field**, so `pairing.json` grants, `"open"` policy or explicit pairing codes govern them. Policy and pairing checks use `ChannelEvent`'s `sender` (`sender_id` when `Some`, else `peer_id`); on Signal `sender_id` is `sourceUuid` when present else `sourceNumber`/`source`, so `pairing.list` and `pairing.approve` consistently key that same identifier. `DmPolicy` has serde strings `"pairing"` (schema **default**, `waseemos-types/src/session.rs:96–99`), `"open"` and `"closed"`. Slack policy fields are also nested under `slack.dm` (`slack.dm.policy`, `slack.dm.allow_from`, `server.rs:202–203`).
  - **Startup config vs live settings:** `route_message` reads channel `dm_policy`/`allow_from` and `agents.defaults.activation` from `GatewayState`'s immutable startup `pub config` (`server.rs:190–207,229`, `runtime.rs:26`), not `settings.snapshot()`. Changing `gateway.web_ui` via `webui.set` updates both live settings and the `web_ui` watch channel, but `channels.*` and `agents.defaults.activation` changes in a JSON config file only take effect after a gateway restart (`agent.configure` also cannot change `channels` or `agents.defaults`). `run_message_inner` (`runtime.rs:297`) and `files_rpc` (`file_rpc.rs:8`) read `self.settings.snapshot()` for agent/workspace settings.
- **Policy decisions:** If `policy != Open` and sender is neither `"*"` nor an exact entry in `allow` nor in `pairing` grants:
  - Pairing prompt (`"Access requires approval. Pairing code: ... Ask the operator to approve this code for ..."`) is sent **only when `policy == Pairing` and `direct` is true**, where `direct` means `group_id` is `None` or Slack channel ID starts with `D`. Non-direct group senders are dropped silently to the chat (only a `warn!` log `"Sender rejected by channel access policy"`).
  - `Closed` policy never sends a pairing prompt and drops the message with the same warn log.
- **Group mention gate (`server.rs:235–248`, `W-P0-07`):** When the message is a group message (non-Slack-`D` `group_id` present) and `agents.defaults.activation` is `ActivationMode::Mention` (the schema default; enum values are `"Mention"` and `"Always"`), the router trusts adapter-supplied structured metadata `ChannelEventKind::Message.mentioned_bot: Option<bool>`: `Some(true)` routes, `Some(false)` is ignored (literal text is never consulted), and `None` falls back to the documented literal lowercase substring `"@waseemos"`. Telegram computes mentions from real UTF-16 entity offsets (`Mention` tag matching the bot username, `TextMention` matching the bot user ID, or a reply to the bot); Discord from native `<@bot_id>`/`<@!bot_id>` mention IDs or reply-to-bot author; Slack from `app_mention` events or `<@BOT_USER_ID>` tags. WhatsApp, Signal, iMessage and BlueBubbles emit `mentioned_bot: None` and use the literal fallback. `Always` disables mention filtering. `SessionState.activation` is separate and unused.
- **Sessions, buffering and chunking:**
  - Reply target `target = group_id.unwrap_or(&event.peer_id)`; session ID = `"{channel}:{target}"` (`server.rs:236–237`), so all members of a group share one conversation session and its mutex.
  - Every gateway session gets `SessionState.key = SessionKey::new(ChannelKind::Webchat, "gateway", id)` (`runtime.rs:430`) regardless of origin channel (cosmetic/internal key field; canonical form `"webchat:gateway:<session_id>"`).
  - Replies are buffered until the agent run completes (only `TextDelta` accumulated; thinking/tool progress is not sent to chats) and sent as plain text (`OutboundMessage::text` with `reply_to: None`), split by Unicode `.chars().count()` at `channel.max_message_length()`:
    - whatsapp 65,536; telegram 4,096; discord 2,000; slack 3,900; signal 6,000; imessage 20,000; bluebubbles 20,000; webchat 100,000; matrix 65,536; msteams 28,000; zalo/zalouser 10,000; nostr 10,000; mattermost 16,383; nextcloud-talk 32,000.
  - If `run_text` errors, `serve` logs `"Channel message failed"` and sends **no** error text to the chat (`server.rs` worker loop). Slack non-DM channels isolate sessions per thread root (`slack:<channel>:<root_ts>`) and reply in thread via `thread_ts` (`W-P1-13`); Slack DMs stay single-session and reply in thread only when the inbound message carried `thread_ts`.

### Per-adapter status and known defects

All 7 adapters have real network/OS implementations (none simulate success in current code), but several have open correctness defects tracked in `WORK.md`. **None of the 7 live messaging integrations was tested against a live external account/server in this audit.**

| Channel | Implementation and verified behavior | Known defects / caveats (`OPEN`) |
| --- | --- | --- |
| **Telegram** | `teloxide` long polling (`Update::filter_message`), bot users skipped, `get_me` at startup; `connected` flag true while dispatcher task runs, false after it ends. `send_message` parses `to` as numeric `i64` `ChatId` only (`@username` targets rejected) and supports text (with `reply_to`), photo, video, audio, voice, document, sticker; 4,096-char chunks | `webhook_url` and `groups` config fields were removed in `W-P1-08` (long polling only); `telegram_error` scrubs `/bot<TOKEN>/` URLs from errors (`W-P0-05`); group messages carry `sender_id` (`W-P0-06`); `mentioned_bot` is computed from Telegram mention entities, `TextMention` user IDs and replies to the bot (`W-P0-07`). Also bots in groups are subject to BotFather privacy mode |
| **Discord** | `twilight` shard 0 with intents `GUILD_MESSAGES \| DIRECT_MESSAGES \| MESSAGE_CONTENT` (**privileged Message Content intent must be enabled in Discord Developer Portal**), `current_user` precheck, `connected` true only after `Ready`/`Resumed`. `group_id` = channel ID for guild channels; `AllowedMentions::default()` blocks accidental mass mentions; token never placed in URLs | `discord.guilds` config field removed in `W-P1-08`; `mentioned_bot` is computed from native mention IDs and reply-to-bot author (`W-P0-07`); attachments ignored on ingress; `media_max_mb` defaults 10 MiB (`onboard` writes 25) |
| **Slack** | Socket Mode (`auth.test` + `apps.connections.open`), envelope ACK, accepts `message` and `app_mention` events without `bot_id`/`subtype`. HTTP `api` helper uses `.bearer_auth(token)` and `.without_url()`. Real external file upload flow (`files.getUploadURLExternal` → upload → `completeUploadExternal`) and `thread_ts` reply support; `mentioned_bot` is `Some(true)` for `app_mention` or `<@BOT_USER_ID>` tags (`W-P0-07`). Non-DM channels isolate sessions per thread root (`slack:<channel>:<root_ts>`) and reply in thread; Socket Mode reconnects automatically after `disconnect`/EOF/close with bounded exponential backoff (`W-P1-13`). | Needs both bot token and app token (`SLACK_BOT_TOKEN` without `SLACK_APP_TOKEN` fails startup). Live Slack workspace acceptance remains in `W-P2-06`. |
| **WhatsApp** | Native `whatsapp-rust =0.9.0` client with patched SQLite encrypted session DB (`session_path` or `~/.waseemos/whatsapp/session.db`); QR codes surfaced via `on_qr_code` into `channel_qr` (returned by `channels.login` `qr` field); `is_connected` checks both client socket and login state. `allow_from` and outbound targets normalize phones, `:device` JIDs, `@lid` and `@g.us` verbatim via `normalize_whatsapp_address` (`W-P1-14`). Outbound stickers/contacts/locations are rejected before media upload. `channels.logout` reports unconfirmed deregistration and shutdown failures. | Inbound media ignored by gateway. Live linked-phone acceptance remains in `W-P2-06`. |
| **Signal** | Spawns supervised `signal-cli jsonRpc` subprocess (`--verbose` if `signal.verbose`, `kill_on_drop`), `listAccounts` startup handshake before `connected = true` (15s probe timeout), 60s RPC timeouts; best-effort `listGroups` group seed + inbound `groupInfo.groupId` learned into bounded `known_groups` (4096). Inbound DM `peer_id` = `sourceNumber` else `sourceUuid` else `source` (usable reply address); group `group_id` = raw base64 `groupInfo.groupId`; `sender_id` = `sourceUuid` when present else `sourceNumber` else `source` (stable identity used for `dm_policy`/pairing `sender` checks and pairing prompts). Outbound target resolution (`build_send_params`): `group:<base64>` with non-empty suffix or a `known_groups` raw base64 ID → `groupId` (exact base64 `+`/`/`/`=` preserved, never digit-stripped); valid UUID → unchanged UUID string in `recipient`; E.164 phone (optional `+`, digits/spaces/hyphens/parentheses, 7–15 digits after `+`) → normalized `+<digits>`; anything else → explicit error and zero `send` RPC. Media via temp file + `attachments` parameter held alive on disk through the RPC and deleted after `send_message` returns | **Supervision and reconnect (`channels.signal`):** `auto_reconnect` (bool, default **false**) enables a supervisor task that detects stdout EOF/process exit, immediately flips `is_connected` to false, fails all pending RPC callers with an explicit `signal-cli exited` error (no 60s hang), waits `reconnect_delay_secs` (`1..=300` validated, default **5 s**) backoff and respawns with fresh pipes + `listAccounts` handshake before reconnecting. `max_reconnect_attempts` (u32, default **0** = unlimited retries with backoff; `1..=1000` caps respawn attempts per disconnect incident, counter resets after a successful reconnect; exhaustion leaves channel disconnected without an infinite spawn loop). `stop()` cancels supervision first so intentional stop never respawns. **Linking:** `start_linking`/`finish_linking` removed (were 0-caller); linking a Signal device is a `signal-cli` prerequisite run with the official CLI (`signal-cli -a <number> link -n WaseemOS`), and `channels.login` returns that actionable command in `guidance` for a disconnected Signal channel. Live Signal sandbox DM/group acceptance requires a linked `signal-cli` account and is tracked under `W-P2-06` (not claimed by offline protocol-fixture tests). Inbound attachments/media are not downloaded (text-only ingress). |
| **iMessage** | macOS-only: read-only SQLite poll of `~/Library/Messages/chat.db` joining `chat`/`chat_message_join`/`chat_handle_join` for DM and group routing (fails closed if a group row lacks a chat GUID), `streamtyped` `attributedBody` decoder (1 MiB cap) with surfaced `skipped_attributed_body_count` in `channels.status` diagnostics, and `osascript` using safe `on run argv` (`buddy` for DMs, `chat id` for groups — never interpolating user text), 30s timeout and `kill_on_drop` (`W-P1-12`). Non-macOS `start` returns explicit `"Native iMessage requires macOS"`. | Enabling `imessage` on Windows/Linux fails and aborts gateway startup. Requires macOS Full Disk Access for `chat.db` and Automation permission for Messages.app. Outbound media rejected (`supports_media()` is `false`). Live macOS verification remains in `W-P2-06`. |
| **BlueBubbles** | Text-only HTTP polling worker over the documented BlueBubbles Server REST API (routes verified against `BlueBubblesApp/bluebubbles-server` `httpRoutes.ts`/`chatRouter.ts`/`messageRouter.ts`, `W-P0-08`): auth probe `GET /api/v1/ping?password=...` expecting `data == "pong"` during `start` (waits up to `timeout_secs.clamp(1, 10)` for `Connected`); chat list `POST /api/v1/chat/query` `{limit: 50, offset: 0}`; polls every `poll_interval_secs` (default 5 s) the top **5** chats, fetching **20** latest messages each via `GET /api/v1/chat/{guid}/message?limit=20&sort=DESC&with=attachment`; text send via `POST /api/v1/message/text` addressed by chat GUID; DM handle targets resolve through the chat cache or `POST /api/v1/chat/new` `{addresses, service: "iMessage"}`. Chat GUIDs (including group GUIDs containing `;`) are used verbatim, never normalized as phone handles. `camelCase` message/chat/attachment structs with serde defaults; both the `chats` array and singular `chat` are parsed. Per-chat high-water cursors with 2 s overlap seeded on first successful poll; bounded 5,000-entry GUID dedup cache. Poll failures are tracked (`consecutive_poll_failures`, `last_poll_error`, `last_success_unix`); **3 consecutive failed poll cycles** mark the channel `Reconnecting`, and a cycle where every chat fetch fails is reported as an error instead of silent success. `auto_reconnect`, `reconnect_delay_secs` (default 5 s) and `max_reconnect_attempts` (default 10) remain active. `stop` aborts the worker (bounded 5 s) and `Drop` aborts it; no requests continue after `stop`. `supports_groups()` is `true`. Error text is scrubbed and bounded (`W-P0-05`) | `websocket_password` removed from config (was inert; HTTP polling only). Inbound attachments/media are not downloaded (text-only ingress, `message.text` only). Needs real BlueBubbles Server verification for end-to-end iMessage delivery (`W-P2-06`) |

**Capability metadata (`waseemos-types/src/channel.rs`, `W-P1-15`):** `supports_media()` is `true` only for `Whatsapp`, `Telegram`, `Discord`, `Slack`, `Signal` (outbound media actually implemented); `Imessage` and `BlueBubbles` explicitly reject media in `send_message`, so their flag is `false`. `supports_groups()` is `true` for all 7 wired adapters (`BlueBubbles` in `W-P0-08`, `Imessage` in `W-P1-12`). `supports_reactions()` and `supports_typing()` are `false` for every kind (no adapter implements them). Metadata-only variants report `max_message_length() == 0` (no adapter), while `Cli`/`Tui` report `usize::MAX`. Exhaustive tests cover all 17 variants, and WS tests verify unsupported-kind rejection with no pairing grant.

### `CanvasHost` live preview (opt-in, loopback-only, `W-P1-24`)

- The former standalone `WebChatChannel` (`webchat.rs` / `webchat_ui.html`) has been removed; the embedded gateway UI on `/` is the sole browser chat interface.
- **`CanvasHost`** (`waseemos-web/src/canvas.rs`) is integrated opt-in under `canvas` config (`enabled` default `false`, `bind` default `"127.0.0.1"` loopback-only enforced by `validate_config` and `CanvasHost::new`, `port` default `0`, `root` default `<workspace>/canvas`, `live_reload` default `true`). It enforces loopback `Host` and matching `Origin` on `/_canvas_ws`, advertises its active URL as `canvas_url` in `gateway.status`, and stops cleanly on gateway shutdown.

### CDP browser acceptance examples (manual tools, not `cargo test` targets)

`crates/waseemos-browser/examples/` contains CDP probe programs run manually against a Chromium/Edge browser and a live gateway:
- `ui_probe.rs` visits the actual embedded UI in Chromium/Edge, checks desktop/mobile layouts and theme persistence, tests key masking, previews and attaches a generated real PNG, clicks Codex status and Automation create, and captures screenshots. Passing `--workspace <path>` uses a real temporary workspace image and cleans it up. Use `--skip-model` to omit only the live inference step; without it the probe requires a reachable configured model and checks the actual response. Run destructive UI acceptance only against a disposable gateway because the probe creates a cron job. The real Edge control-button probe passed locally on 2026-12-26; its scope and omitted live model check are recorded in [verification/verification-browser-probe.json](verification/verification-browser-probe.json). Full model, settings mutation, and external provider acceptance remain tracked under `W-P2-06`.
- `agent_settings_probe.rs` mutates agent settings on a running acceptance gateway (historically `max_rounds` → `77`, desktop 1440 and mobile 390 widths) and checks persistence; it likewise requires a disposable/isolated gateway instance and was not run in this audit.

## Build and verify

Use pinned Rust `1.99.1` with `rustfmt`, `clippy`, and the `wasm32-wasip1` target (`rust-toolchain.toml`; `Dockerfile` builds with the matching digest-pinned `rust:1.99.1-bookworm` image). `Cargo.toml` includes a minimal vendored patch at `vendor/proc-macro-error2` to resolve the Rust 1.99 future-incompatibility error in `teloxide → aquamarine → proc-macro-error2`. On Windows, install MSVC C++ build tools and the Windows SDK; `waseemos-cli/build.rs` embeds the application icon and manifest resource via `embed-resource` on Windows.

`.cargo/config.toml` defaults Cargo to one build job (`[build] jobs = 1`) to keep memory and disk use low on constrained machines; pass `--jobs N` or set `CARGO_BUILD_JOBS` to build faster. Run Cargo commands sequentially and never overlap two builds on one target directory.

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo build --workspace --all-targets --locked
# Release build of the binary only:
cargo build --release -p waseemos-cli --locked
```

`cargo test` builds test harness binaries in `target/debug/deps/` — it does **not** produce `target/debug/waseemos.exe`. Only `cargo build` (or `cargo build -p waseemos-cli`) produces `target/debug/waseemos.exe`.

## Verification status

The repository pins Rust `1.99.1` and the `wasm32-wasip1` target in `rust-toolchain.toml` and patches `proc-macro-error2` via `vendor/proc-macro-error2` so the build runs cleanly under Rust 1.99 without future-incompatibility warnings. Scoped adapter evidence is recorded in [verification/verification-p2-channel-actor-2026-12-28.json](verification/verification-p2-channel-actor-2026-12-28.json), [verification/verification-p3-slot-catalog-2026-12-28.json](verification/verification-p3-slot-catalog-2026-12-28.json), [verification/verification-p4-trust-primitives-2026-12-28.json](verification/verification-p4-trust-primitives-2026-12-28.json), and [verification/verification-p5-wasi-host-2026-12-29.json](verification/verification-p5-wasi-host-2026-12-29.json).

Hosted CI (`.github/workflows`) runs these gates on every push together with the container build and smoke test, a reproducible-release hash comparison and Trivy/Gitleaks scans; see [STATUS.md](STATUS.md) for the latest results. Live provider calls and live channel delivery need real accounts and are not exercised by CI. Verification records in [verification/](verification/) apply only to their recorded dates and source snapshots.

Recommended local gates:

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo build --workspace --all-targets --locked
python scripts/verify-docs.py
python scripts/check-deps.py
```

See [WORK.md](WORK.md) for the binding Definition of Done, evidence requirements and the remaining open backlog items. See [verification/](verification/) for scoped result records and their source hashes.

## License

The project is copyright Muhammad Waseem Akram (Waseem Jutt). Use and redistribution terms are in [LICENSE](LICENSE).
