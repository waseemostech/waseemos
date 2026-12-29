# Containers, data lifecycle and diagnostics

The Docker image (`Dockerfile`) builds a static `x86_64-unknown-linux-musl` executable with Rust `1.99.1` and runs the gateway as UID/GID `65532:65532` in Google's Distroless `static-debian13:debug-nonroot` runtime. Both multi-platform image manifests are pinned by SHA-256 digest in the Dockerfile, and `rust-toolchain.toml`, Docker and CI use the same exact Rust version. The build passes `RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=static"` because Rust 1.99 links musl targets as static PIE (`-static-pie` + `rcrt1.o`), while Debian bookworm's `musl-gcc.specs` has no `static-pie` rule and otherwise emits a dynamically linked PIE with `/lib/ld-musl-x86_64.so.1`; the following `readelf` gate fails the build if a program interpreter or a `NEEDED` dynamic entry is present. The runtime carries the BusyBox shell at `/busybox/sh` so Linux `exec` (`sh -c`) and background `process` tools work; it has no package manager or general Debian userland.

`waseemos-types` embeds `SOURCE_DATE_EPOCH` as build metadata when supplied; source builds without it use `0` instead of wall-clock time. Release builds should set it from the source commit timestamp and set `GIT_COMMIT` to the reviewed source revision. Builds from source archives without Git metadata remain deterministic when the same toolchain, dependency lockfile and environment are used.

Model weights and provider accounts remain external. The container cannot drive a native Windows desktop. It does not mount the Docker socket or host filesystem. Agent shell commands execute inside the application container with the container user's OS permissions; `agent.access = "workspace"` restricts file-tool paths and command working directories, not OS shell privileges. The separate `sandbox_exec` tool is available when the process can reach a Docker daemon; it mounts only the configured workspace. The shipped distroless application image does not include Docker CLI or a Docker socket, so this tool is unavailable there unless an operator deliberately provides both.

## Start with Docker Compose

Install a working Docker Engine/Desktop with Compose v2, then create a credential:

```powershell
powershell -File scripts/container-secret.ps1
docker compose config --quiet
docker compose up --build -d
docker compose ps
docker compose logs --tail=100 -f gateway
```

On Linux/macOS run `sh scripts/container-secret.sh` instead (requires OpenSSL). Both scripts refuse to overwrite an existing `secrets/gateway-token.txt` (`noclobber` in the `.sh` script). Compose mounts the file at `/run/secrets/gateway_token`; the CLI reads it via `WASEEMOS_GATEWAY_TOKEN_FILE` before starting the gateway (`main.rs:229–238`).

`read_gateway_token` (`waseemos-config/src/secrets.rs`) trims trailing `\r`/`\n` only and rejects content longer than 4096 bytes, empty tokens, or tokens containing any whitespace character. Do not set both `WASEEMOS_GATEWAY_TOKEN` and `WASEEMOS_GATEWAY_TOKEN_FILE` — CLI startup rejects that combination.

On Unix `scripts/container-secret.sh` sets `umask 077`, `secrets/` mode `0700` and the token file mode `0444` so container UID 65532 can read the bind-mounted file while other host users cannot traverse its private directory. Keep that directory private when moving the file.

Open `http://127.0.0.1:18789` and connect with the token in `secrets/gateway-token.txt`. The Compose host port binds to loopback; the container listens on `0.0.0.0` with required token auth. Never publish the gateway directly on the Internet without a correctly configured TLS proxy.

The default Ollama endpoint in Compose is `host.docker.internal:11434`. A host Ollama service bound only to `127.0.0.1` may be unreachable from a container; configure the host service/firewall deliberately, or use the isolated Compose Ollama overlay (`compose.ollama.yaml` uses image `ollama/ollama:0.40.5`):

```powershell
docker compose -f compose.yaml -f compose.ollama.yaml up --build -d
docker compose -f compose.yaml -f compose.ollama.yaml exec ollama ollama pull qwen3:1.7b
```

The optional Ollama service publishes no host port. Model download requires network access and disk capacity. Until the model is pulled and served, chat returns a real provider error. Gateway health checks (`/api/health` and the hidden `waseemos healthcheck` command) measure HTTP liveness of the gateway process only, not model availability, inference accuracy or account authentication.

`configs/container.json` is copied into a fresh data volume once; existing named volumes keep their persisted settings on rebuild. Persistent named volumes hold configuration/sessions/credentials/JSON logs (`WASEEMOS_HOME`) and the agent workspace. For the host model endpoint use `WASEEMOS_OLLAMA_URL`; this runtime override takes priority over saved `providers.ollama.base_url` (`io::apply_env_overrides`). `WASEEMOS_MODEL` also overrides the saved `agent.model` in the container/CLI startup path. Remove those overrides from Compose if model selection should be controlled solely by persisted settings.

```powershell
docker compose stop
docker compose start
docker compose down
```

`down` retains named volumes; `down --volumes` deletes their data. Docker stop uses SIGINT, matching the gateway's graceful shutdown handler. The image root filesystem is read-only (`compose.yaml`) apart from data/workspace volumes and bounded tmpfs `/tmp` (256 MiB); `cap_drop: ALL`, `no-new-privileges` and `pids_limit: 256` apply.

Browser binaries, AWS CLI, FFmpeg and channel-specific native executables are **not** bundled in the image. The opt-in media tools (`tools.media.enabled`, default `false`) require real `ffmpeg`/`ffprobe` binaries inside the container or on `PATH` and fail with an explicit prerequisite error when they are absent; hosted transcription uses a configured API-key environment variable and local transcription requires a user-supplied whisper.cpp executable plus `.bin`/`.gguf` model file (`W-P1-07`). The `exec` tool inside the container runs `/bin/sh` (BusyBox at `/busybox/sh` on `PATH`). Building the full workspace with native channels requires several GB of RAM/disk; `.cargo/config.toml` sets `[build] jobs = 1` in this repo, which serializes compilation and extends cold build times substantially (override `--jobs` on capable machines).

The local-model container profile uses a 6144-token approximate input budget plus 2048 output tokens within Ollama's configured 8192-token context (`num_ctx`). Set these deliberately when changing models: `context_tokens` is an approximate bytes/4 input budget, not an Ollama KV-cache token guarantee.

## Data files, lock and restart semantics

All of the following paths are rooted at `WASEEMOS_HOME` (default `~/.waseemos`):

| Path | Contents and durability |
| --- | --- |
| `waseemos.json` (or `--config` / `--profile NAME` path) | Active config file (parsed as JSON5). `load_config`/`save_config` do not validate by themselves; gateway startup, TUI form save and RPC settings mutators validate. |
| `gateway.lock` | Kernel file lock acquired by normal `waseemos gateway` and TUI-owned `GatewayService` inside `GatewayServer::start_with_config_path` before `cron.db`/sessions open. Held until process exit/drop. **`gateway --force` is a deprecated no-op and never bypasses this lock (`W-P0-03`).** Never run two gateways sharing one `WASEEMOS_HOME`: each `SessionStore` caches an in-memory map and writes whole session JSON files independently, and both would poll the same `cron.db`, risking lost session updates and duplicate cron executions. |
| `sessions/<sha256(session_id)>.json` | Versioned (`version: 2`) conversation history. Written atomically via temp file + `sync_all` + persist. On startup, corrupt, future-version (`version > 2`) or filename/id-mismatched files are moved byte-identically to `sessions/quarantine/` under the default `SessionCorruptionPolicy::Quarantine` (counted in `gateway.status.quarantined_sessions`); the opt-in `fail_closed` policy aborts startup instead (`W-P0-09`). |
| `cron.db` | SQLite store of scheduled cron jobs (`cron_jobs`) and bounded run history (`cron_runs`, last 50 runs per job). Opened at `GatewayState` creation; the scheduler worker starts in `GatewayServer::serve` unless `WASEEMOS_SKIP_CRON=1` (exact string `"1"`), in which case persisted jobs are still loaded and listed while every schedule/run action fails with the explicit disabled error (`W-P1-09`). |
| `pairing.json` | Persisted channel pairing approvals (`ChannelPairing::open`), independent of in-memory pending pairing codes. |
| `webhooks.db` | SQLite webhook endpoint registrations and replay nonces (`W-P1-10`, WAL mode, `0600` on Unix / inherited user-profile ACL on Windows). Non-ephemeral endpoints and nonces within `webhooks.replay_window_secs` survive restart; `ephemeral: true` registrations are RAM-only and not stored here. |
| `auth-profiles.json` | Provider auth profiles (`AuthStore`), read only when a provider has no explicit `api_key`/`api_key_env` value and `auth_required` is true. Saved atomically with owner-only permissions on Unix. |
| `logs/` (or `WASEEMOS_LOG_DIR`) | Daily JSONL log files (`waseemos*.jsonl`), retaining seven files. |
| `<workspace>/.waseemos/memory` | Tantivy BM25 memory index (`agents.defaults.workspace`, default `~/waseem`, **not** `WASEEMOS_HOME`). Separate `WASEEMOS_HOME` instances still share this index unless `agents.defaults.workspace` is also changed. |
| `<workspace>/skills/**/SKILL.md` | Skills discovered per agent run. Duplicate `name` values or malformed frontmatter cause that agent run to fail with an error. |

**State that is lost on every gateway restart:**
- Execution approvals (`ExecApprovals` is in-memory; pending or even approved-but-unconsumed approval IDs vanish).
- Background `process` jobs and `browser` pages (child shells get dropped/killed per process manager drop semantics; `BrowserManager` browser instance lives only in-process). Persistent browser profile is not used — every browser session starts with a fresh temporary profile, so site logins are lost when browser pages are closed or gateway exits.
- Pending pairing codes, cached channel QR codes (`channel_qr` map; persisted `pairing.json` grants survive), in-memory Web UI activity and TUI activity lists.
- In-memory rate limiter token buckets for webhook IDs (nonces and endpoint registrations themselves persist in `webhooks.db`) and unauthenticated `connect` retry state (there is no WS `connect` retry rate limiter today).

**Webhook operations (`W-P1-10`):** `webhooks.base_path` and other `webhooks.*` config fields apply after gateway restart (route mounting and receiver config are built at startup). With `target_session` set, delivery is synchronous `await_run` — external senders and reverse proxies (`proxy_read_timeout`) must use timeouts greater than `agent.response_timeout_secs` (default 300 s). Prompt payloads for the model are bounded to 64 KiB serialized JSON and wrapped in explicit untrusted-data tags, but `target_session` still executes a real agent on external input: use `agent.access = "workspace"`, restrictive `agent.tool_allow`/`tool_deny`, or a dedicated non-privileged profile for public webhooks. Detailed contract in README Webhooks.

**Cancellation and shutdown behavior (`W-P0-02`):**
A normal runner return (`Ok` or `Err`) saves the session before responding. **Dropping the run future** — closing the WebSocket, Web UI Cancel or browser `agent.send` timeout, TUI `Ctrl+X`, HTTP client disconnect, or gateway shutdown — triggers the detached turn-journal writer, which finalizes the interrupted turn: user message, completed tool results and partial assistant text are kept, `interrupted: true` is recorded, and orphaned tool calls are closed with explicit interrupted results. `agent.abort` and `gateway.stop` cancel active runs cooperatively. External side effects already performed by tools are not undone.

**Environment variables controlling runtime behavior (verified in code):**

| Variable | Effect and where it applies |
| --- | --- |
| `WASEEMOS_HOME` | Data directory root (config default path, `gateway.lock`, `sessions/`, `cron.db`, `pairing.json`, `auth-profiles.json`, default `logs/`). Does not move default workspace `~/waseem`. Precedence: `WASEEMOS_HOME` → legacy `WASEEMBOT_HOME` → existing `~/.waseemos` → existing legacy `~/.waseembot` → fresh `~/.waseemos`. Config defaults to `<home>/waseemos.json` and falls back to an existing `<home>/waseembot.json` until the new file is created. All `WASEEMOS_*` environment variables in this table fall back to their legacy `WASEEMBOT_*` counterparts when the new variable is unset. |
| `WASEEMOS_MODEL` | Overrides `agent.model` in `io::apply_env_overrides` (CLI commands). |
| `WASEEMOS_OLLAMA_URL` | Overrides `providers.ollama.base_url` in `io::apply_env_overrides`. |
| `OLLAMA_HOST` | Fallback Ollama base URL in `factory.rs` when `providers.ollama.base_url` is `None`. |
| `WASEEMOS_PORT` | Sets `gateway.port` in `io::apply_env_overrides` (non-numeric/out-of-range values log a warning and are ignored). |
| `TELEGRAM_BOT_TOKEN` | Sets `channels.telegram.bot_token` **and forces `enabled = true`** (can enable a channel unintentionally; startup then requires Telegram `get_me` to succeed). |
| `DISCORD_BOT_TOKEN` | Sets `channels.discord.token` **and forces `enabled = true`**. |
| `SLACK_BOT_TOKEN` (and `SLACK_APP_TOKEN`) | Sets `bot_token`, also sets `app_token` only if `SLACK_APP_TOKEN` is present, and **forces `enabled = true`**. Setting `SLACK_BOT_TOKEN` without `SLACK_APP_TOKEN` enables Slack and then fails startup when Slack `start` requires the app token. |
| `WASEEMOS_GATEWAY_TOKEN` / `WASEEMOS_GATEWAY_TOKEN_FILE` | Gateway token credential / file path (file overrides config token and sets `auth.mode = "token"`; mutually exclusive env vars; file rules above). |
| `WASEEMOS_GATEWAY_PASSWORD` | Fallback password used by `GatewayClient` (`from_config`) when `gateway.auth.password` is unset in config. |
| `WASEEMOS_GATEWAY_URL` | Overrides the full WebSocket URL used by `GatewayClient` (`agent`, `send`, `channels`, `pairing` CLI commands and TUI client connections). Must include `/ws` if pointing to this gateway. |
| `WASEEMOS_SKIP_CRON` | Only exact value `"1"` disables cron execution while keeping data consistent (`W-P1-09`): persisted jobs are still loaded from `cron.db` and shown by `cron.list`; `cron.runs`, `cron.delete`, creating disabled jobs (`enabled:false`) and disabling an existing job work; `cron.run`, creating/enabling a job and updates that leave a job enabled fail with `Cron scheduling is disabled by WASEEMOS_SKIP_CRON=1`. No worker is spawned and no scheduled run fires. |
| `WASEEMOS_BROWSER_PATH` | Path to Chromium/Chrome/Edge executable used by `waseemos-browser`. |
| `WASEEMOS_CODEX_PATH` | Path to official Codex CLI executable used by Codex login status/login and `codex/<model>` inference (`codex exec`). |
| `WASEEMOS_LOG_DIR` | Directory for JSONL logs (defaults to `<WASEEMOS_HOME>/logs`). Unusable directory fails startup explicitly (except `healthcheck` which runs before logging init). |
| `WASEEMOS_LOG_FORMAT` | Exact value `json` selects JSON stderr console format; any other value uses compact (with `--no-color`) or pretty ANSI console format. File logs are always JSON. |
| `RUST_LOG` | `tracing_subscriber::EnvFilter` directive (`waseemos-logging/src/lib.rs:16–18`); if unset or invalid, defaults to `debug` when CLI `--verbose` / `gateway --verbose` is set, else `info`. |
| `WASEEMOS_LIVE_MODEL` | Used **only** by the opt-in `#[ignore]` test `crates/waseemos-gateway/tests/live_ollama.rs` to choose the live Ollama model (default `ollama/qwen3:0.6b`). |
| `WASEEMOS_TEST_FFMPEG` / `WASEEMOS_TEST_FFPROBE` | Used **only** by the real media pipeline tests (`crates/waseemos-media/tests/media_pipeline.rs`, `crates/waseemos-agent/tests/media_tools.rs`) to locate real FFmpeg/ffprobe binaries; default `ffmpeg`/`ffprobe` from `PATH`. |
| `OPENAI_API_KEY` (or the variable named by `tools.media.transcription.api_key_env`) | Read at call time by the opt-in `transcribe` tool when `tools.media.transcription.backend = "hosted"`; sent as `Authorization: Bearer <key>` to the configured `base_url`. Never written to config or logs. |

No `.env` loader and no login-shell environment import exist in the binary: the uncalled environment-loader modules were deleted in `W-P1-04`, and the former login-shell fallback variables were removed with them. Set variables in the process environment (shell, service unit or Compose `environment:`). Precedence: CLI flags > process environment (applied by `io::apply_env_overrides` for the documented keys) > JSON5 config > schema defaults.

## Trace an error

Every normal CLI/TUI launch writes JSONL logs to `<WASEEMOS_HOME>/logs` or `WASEEMOS_LOG_DIR` (skipped only for `waseemos healthcheck`, which exits before tracing init). `waseemos doctor` prints the log directory, probes Docker availability (`Sandbox::is_available()` — real Docker check with a five-second bound), validates the loaded config via `validate_config`, and tests binding `127.0.0.1:<port>` — note `doctor` tests `127.0.0.1` specifically even if `gateway.bind` is another interface, so its port line reflects loopback port availability only. Docker is optional for native execution.

TUI launches write logs only to files (console layer disabled when `terminal_mode` is true), so terminal rendering is not disturbed. Panic hooks log source location and a forced `Backtrace` to JSON logs while preserving the standard stderr panic report. Log writes are synchronous and seven daily files are retained; there is no per-day byte cap, so monitor disk usage for verbose runs. New directories are owner-only (`0700`) on Unix; Windows inherits folder ACLs. Docker's json-file logging driver retains three 10 MB files per service per `compose.yaml`.

Every HTTP response (including static assets and `/api/health`) passes through `observability::trace_request` and carries a generated `x-request-id` response header. Client-supplied `x-request-id` values are replaced. Logs record method, matched route, status and time until response headers; they exclude raw query strings, arbitrary unmatched paths, request bodies and credential headers. SSE body duration is represented by separate `agent_run` completion/failure events carrying generated `run_id` values, error categories and elapsed time. Tool events record tool names, success/failure and elapsed time. RPC dispatch failures emit warning events with `rpc_trace_id` values and `error_category`/`elapsed_ms` — these trace IDs appear in logs, not in the WS error envelope returned to the client.

New diagnostics do not intentionally record prompts, model output, tool arguments/results, credentials or user session identifiers. Errors returned to authenticated clients still carry normal actionable details. **Known static leak risks outside the tracing layer** (tracked P0 in `WORK.md`, not observed live in this snapshot's tests because no real Telegram/BlueBubbles credentials were used):
- Telegram adapter formats `teloxide`/reqwest errors with plain `error.to_string()` (`telegram.rs:40–42,107–169`); Telegram osAPI URLs embed `/bot<TOKEN>/` in the path, which reqwest error strings can include.
- BlueBubbles passes `api_password` as a URL query parameter (`.query(&[("password", ...)])`) and formats reqwest errors with `"{}"` without `.without_url()` (e.g. `bluebubbles.rs:391–393,439–441,509–511`, and `warn!` logging at `:571`), so connection/timeout/TLS errors can include `?password=...` in logs or RPC error strings. (Slack's API helper and `ollama.rs`/`sse.rs` use `.without_url()`, and Slack tokens travel in `Authorization: Bearer` headers rather than URLs.)

Inspect and redact logs before sharing. No remote telemetry service receives logs automatically.

## Automated checks

`scripts/container-smoke.sh` starts a fresh, uniquely named Compose project (`waseemos-test-<epoch>-<pid>`) with an override file (`restart: "no"`, `WASEEMOS_HTTP_PORT=0` for an ephemeral host port) and temporary OpenSSL-generated token. Cleanup trap removes only that Compose project's containers/volumes and its `mktemp` directory. It:
1. Builds `gateway` (`dc build gateway`) unless `WASEEMOS_SMOKE_SKIP_BUILD=1` is set, in which case it only verifies that image `waseemos-rust:local` already exists locally and runs `up -d --no-build`.
2. Waits up to ~120 seconds (60 × 2s) for Docker container health status `healthy` (Docker `HEALTHCHECK` invokes hidden `waseemos healthcheck --port ...`, which makes a bounded real HTTP GET to `/api/health`).
3. Executes inside the container to assert `id -u == 65532`, `command -v sh == /busybox/sh` and executable, `/workspace` and `$WASEEMOS_HOME` writable, and `/run/secrets/gateway_token` readable.
4. Checks over loopback HTTP with `curl --max-time 5`: `/api/health` returns `"status":"ok"`; `/` returns an `x-request-id` header matching `[0-9a-f-]` and an HTML body containing `<!doctype html>`; `/assets/app.css` is byte-identical (`cmp`) to `crates/waseemos-web/assets/app.css`.
5. Checks token enforcement on `POST /api/chat`: no `Authorization` header returns **401**; valid `Authorization: Bearer <token>` (passed via a curl header file so the secret never appears in `argv`) with `{"message":""}` returns **400** validation error. This proves the token is accepted by auth, **not** that a model chat completes — smoke performs zero model inference.
6. Stops the service (`dc stop gateway`), asserts container exit code **0**, asserts logs contain `http_request` and do **not** contain the plaintext token anywhere (`grep -Fq`). The script checks `x-request-id` header format and `http_request` log presence separately — it does not correlate a specific UUID value between response and log line (separate packaged acceptance recorded in historical `verification/verification-docker-tracing.json` checked unique correlated IDs on an earlier build).

Run it only on a machine with Docker, OpenSSL and curl:

```sh
sh scripts/container-smoke.sh
```

The quality workflow (`.github/workflows/ci.yml`) has four jobs: `static` runs the documentation/protocol checker (`scripts/verify-docs.py`), its unit tests, the Node Web UI wiring tests and `scripts/check-deps.py` once on Ubuntu; `workspace` runs formatting, tests and strict Clippy on Linux/Windows/macOS with `Swatinem/rust-cache` build caching and installs real FFmpeg on each runner; `audit` runs RustSec `cargo audit`; `reproducibility` builds the release binary twice in independent target directories and compares the SHA-256. The container/security workflow (`.github/workflows/container.yml`) builds the runtime image, runs `scripts/container-smoke.sh` and scans the image with Trivy. The Gitleaks workflow (`.github/workflows/secrets.yml`) scans complete Git history on every push and pull request; the only `.gitleaks.toml` allowlist entry for a known non-secret string is the exact `CTRL+SHIFT+END` keyboard chord in the Windows desktop native test file; default detection rules remain active everywhere else. All workflow actions are pinned to full commit SHAs with version comments and target the Node 24 runner runtime.

Workflow definitions are not proof of a passing remote run; consult actual run results. Historical hosted runs linked in `verification/verification-docker-tracing.json` (and summarized in `README.md`) belong to earlier commits of a checkout whose `.git` directory is **not present in this source snapshot**, and Docker is not available in this snapshot's local shell (`docker: command not found`). Treat them as historical repository records, not results re-executed here.
