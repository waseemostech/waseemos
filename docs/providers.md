# AI API and local provider configuration

Use `provider/model` IDs. The model suffix is passed through unchanged, including nested names such as `openrouter/vendor/model` (`factory.rs` `ModelId` construction; presets supply only base URLs and default environment variable names, never model IDs). No model list or capability is fabricated. `waseemos providers` prints the protocol families, `COMPATIBLE_PROVIDERS` presets and configured provider base URLs without secrets.

## Protocols, prefixes and credential environment variables

`ProviderKind` JSON/`api_format` values (exact lowercase strings, `serde` default casing on the enum) are:

`"anthropic"`, `"openai"` (Chat Completions), `"openai-responses"`, `"google"`, `"ollama"`, `"bedrock"`, `"openai-compatible"`, `"codex"` (official CLI subprocess).

Default protocol when `providers.<prefix>.api_format` is omitted (`factory.rs:84–101`):

| Model prefix | Default protocol and endpoint | Default credential environment variable | `auth_required` default |
| --- | --- | --- | --- |
| `anthropic` | Anthropic Messages SSE (`https://api.anthropic.com/v1`) | `ANTHROPIC_API_KEY` | `true` |
| `openai` | **OpenAI Responses** SSE (`/v1/responses`) by default; Chat Completions with `api_format: "openai"` | `OPENAI_API_KEY` | `true` |
| `google` or `gemini` | Gemini `streamGenerateContent` SSE, key in `x-goog-api-key` header (`alt=sse`), never in URL query | `GEMINI_API_KEY` (both `google` and `gemini` prefixes) | `true` |
| `ollama` | Native Ollama NDJSON (`http://localhost:11434` if `base_url` and `OLLAMA_HOST` are both unset) | `OLLAMA_API_KEY` (only required if `auth_required: true`) | `false` |
| `bedrock` | AWS CLI v2 `bedrock-runtime converse` subprocess (non-streaming token delivery: emitted after `converse` completes) | AWS CLI credential chain; region from `region` → `AWS_REGION` → `AWS_DEFAULT_REGION` (if still empty, AWS CLI profile decides) | `false` |
| `codex` | Official Codex CLI `codex exec --json` subprocess (read-only sandbox, `--ephemeral`, `--skip-git-repo-check`); JSONL `item.completed`/`item.updated` assistant text streamed as suffix deltas, `turn.completed` usage; the CLI runs its own internal agent loop and its tool activity is never re-executed by WaseemOS | Official `codex login` account sign-in (ChatGPT subscription or API login performed by the account owner); tokens are never read or exported | `false` |
| `openai-compatible` | Chat Completions; requires explicit `base_url` | `<PROVIDER>_API_KEY` (`-` → `_`, uppercase) unless `api_key_env` set | `true` |
| `deepseek` | `https://api.deepseek.com` (Chat Completions) | `DEEPSEEK_API_KEY` | `true` |
| `groq` | `https://api.groq.com/openai/v1` (Chat Completions) | `GROQ_API_KEY` | `true` |
| `mistral` | `https://api.mistral.ai/v1` (Chat Completions) | `MISTRAL_API_KEY` | `true` |
| `openrouter` | `https://openrouter.ai/api/v1` (Chat Completions) | `OPENROUTER_API_KEY` | `true` |
| `together` | `https://api.together.xyz/v1` (Chat Completions) | `TOGETHER_API_KEY` | `true` |
| `xai` | `https://api.x.ai/v1` (Chat Completions) | `XAI_API_KEY` | `true` |
| `lmstudio` | `http://127.0.0.1:1234/v1` (Chat Completions) | `LMSTUDIO_API_KEY` (only required if `auth_required: true`) | `false` |

`COMPATIBLE_PROVIDERS` (`factory.rs:21–70`) has **8** entries: `openai`, `deepseek`, `groq`, `mistral`, `openrouter`, `together`, `xai`, `lmstudio`. Six non-OpenAI hosted presets (`deepseek`, `groq`, `mistral`, `openrouter`, `together`, `xai`) share the Chat Completions adapter; `lmstudio` also defaults to Chat Completions with `auth_required: false`. `openai` is in the preset table for base URL and env name, but its default `api_format` is `openai-responses` unless overridden. Any other unknown prefix (for example `llamacpp`) requires `providers.<prefix>.api_format` and `base_url` explicitly; otherwise `create_provider` fails with a configuration error.

Provider model capabilities and account access still apply. Bedrock token-level streaming is not implemented: `converse` completes before text is emitted. Bedrock explicitly rejects provider `api_key`, non-empty `request_options` and custom `base_url` (`factory.rs:314–320`).

## Local Ollama

Install Ollama from its official distribution, start the actual server, and pull a model:

```powershell
ollama serve
# In another terminal:
ollama pull qwen3:0.6b
$env:WASEEMOS_MODEL = 'ollama/qwen3:0.6b'
cargo run -p waseemos-cli -- gateway
# In another terminal with the same configuration (WS client of the gateway):
cargo run -p waseemos-cli -- agent --model ollama/qwen3:0.6b --message 'Hello'
```

`waseemos agent` is a `GatewayClient` WebSocket client of a **running gateway** (`main.rs:263–272`): it connects to `/ws` (URL from `WASEEMOS_GATEWAY_URL` or derived from `gateway.bind`/`port`, mapping `loopback`/`0.0.0.0`/`localhost` → `127.0.0.1`), authenticates with `connect` using configured token/password (with `WASEEMOS_GATEWAY_TOKEN` / `WASEEMOS_GATEWAY_PASSWORD` env fallbacks), sends `agent.send` (`session` defaults per CLI arg), streams `agent.delta` text deltas to stdout as they arrive and prints a final newline. It does not run an in-process agent if no gateway is listening.

For constrained machines, native request options can limit context/generation:

```json
{
  "agent": { "model": "ollama/qwen3:0.6b" },
  "providers": {
    "ollama": {
      "base_url": "http://127.0.0.1:11434",
      "request_options": { "think": false, "options": { "num_ctx": 4096, "num_predict": 256 } }
    }
  }
}
```

Save it to the active config (`~/.waseemos/waseemos.json`) or a named profile at `~/.waseemos/profiles/<name>.json` selected with `waseemos --profile <name> gateway` (profile names limited to letters, digits, `-`, `_` by `main.rs:214–220`). Profiles and `--config PATH` select the **configuration file only**: sessions, `cron.db`, `pairing.json`, `gateway.lock` and default workspace (`agents.defaults.workspace`, default `<home>/waseem`) are shared across profiles unless `WASEEMOS_HOME` and/or `agents.defaults.workspace` also differ (`server.rs:43`, `schema.rs` `AgentDefaults::default`).

Environment overrides (`io::apply_env_overrides`, called by CLI startup after `load_config`) relevant to providers and model:
- `WASEEMOS_MODEL` overrides `agent.model`.
- `WASEEMOS_OLLAMA_URL` sets `providers.ollama.base_url`.
- Separately inside `factory.rs:298`, `OLLAMA_HOST` is used only as a fallback base URL when `providers.ollama.base_url` is unset.

Model files and a running inference service are required; installing the client alone is insufficient. `.env` files are **not** loaded by the binary (there is no dotenv loader; the uncalled module was deleted in `W-P1-04`): set environment variables in your shell, service manager or Compose `environment:`.

## Hosted APIs: credential and endpoint precedence

Exact credential resolution order in `factory.rs:176–218`:
1. `providers.<provider>.api_key` (non-blank after trim; blank strings are ignored).
2. Environment variable named by `providers.<provider>.api_key_env` if set, otherwise the default env variable in the table above (blank values ignored).
3. If `auth_required` is true and no explicit key/env key was found, `AuthStore` loaded from `<WASEEMOS_HOME>/auth-profiles.json` (`paths::auth_profiles_path`, atomic private JSON save): looks up `profiles` map by provider name (`get_profile(&model.provider)`), or falls back to `default_profile` **only if that profile's `provider` field equals `model.provider`**. A default profile for a different provider is never reused. If `auth-profiles.json` exists and is unreadable/invalid JSON, `AuthStore::load` returns an error (it is not loaded when an explicit key exists or `auth_required` is false).

`base_url` precedence (`factory.rs:219–223`): `providers.<provider>.base_url` → matching auth profile's `base_url` → `COMPATIBLE_PROVIDERS` preset URL. For Ollama, `OLLAMA_HOST` is checked before the built-in `http://localhost:11434` default only when `base_url` is `None` (note: auth-profile `base_url` is not consulted in the Ollama branch at `factory.rs:298` — only `options.base_url` and `OLLAMA_HOST`).

`validate_endpoint` (`factory.rs:377–399`) rejects URLs that are not absolute `http://`/`https://` with a host, or that contain username/password userinfo, query string (so `?key=secret` URLs are refused) or fragment. It also refuses plain `http://` when sending a non-empty key outside loopback (`localhost` or a loopback IP).

When `auth_required` is true and no key is resolved, `create_provider` returns `AuthError` naming the expected env variable or auth profile without embedding a dummy key. `ollama`, `bedrock` and `lmstudio` default to `auth_required: false` (or `false` for `bedrock`); setting `auth_required: true` makes `ollama`/`lmstudio` require a key too. Setting `auth_required: false` on Anthropic/Google omits their auth header (`x-api-key` / `x-goog-api-key` — verified in local wire tests).

## Custom APIs, Azure v1, vLLM and llama.cpp

Configure any named endpoint with one of the `api_format` values listed above. Example llama.cpp server:

```json
{
  "providers": {
    "llamacpp": {
      "api_format": "openai-compatible",
      "base_url": "http://127.0.0.1:8080/v1",
      "auth_required": false
    }
  }
}
```

Select `llamacpp/<the model ID actually loaded by that server>`. vLLM can use the same protocol with its configured URL. For Azure's v1 Chat Completions endpoint, configure the resource's actual `/openai/v1` base URL, `api_key_env: "AZURE_OPENAI_API_KEY"`, and `api_key_header: "api-key"` (verified in local wire tests to replace `authorization` rather than duplicate it). Supply the deployment name as the model suffix.

Custom provider env var name defaults to `<PROVIDER_NAME>_API_KEY` (uppercase, hyphens replaced by underscores) unless it is one of the special cases (`anthropic`, `google`/`gemini`, `ollama`, `bedrock`, or a preset name) or `api_key_env` is specified.

### `request_options` and `api_key_header`

`request_options` is supported by Anthropic, OpenAI Responses, OpenAI Chat Completions, OpenAI-compatible Chat Completions, Gemini and Ollama adapters — **not only Chat Completions** (`factory.rs:237–312` and each adapter's `with_request_options`). It merges top-level JSON key/value pairs into the outbound request body (so nested settings such as Ollama `options.num_ctx` or Gemini `generationConfig.maxOutputTokens` belong under their respective top-level keys).

Protected keys that cannot be replaced:
- Common validation (`lib.rs::validate_request_options`, used by Anthropic, Responses, Gemini, Ollama, and before construction in `factory.rs`): `model`, `messages`, `contents`, `system`, `systemInstruction`, `tools`, `stream`. Note `create_provider` calls `validate_request_options` for **all** formats including Chat Completions (`factory.rs:236`), and `OpenAiProvider::with_request_options` separately checks `model`, `messages`, `tools`, `stream` (`openai.rs`); in the full factory path the stricter common list therefore also blocks `system`/`contents`/`systemInstruction` even for Chat Completions.
- OpenAI Responses additionally forbids (`responses.rs::with_request_options`): `input`, `instructions`, `store`, `previous_response_id`, `conversation`, `background` — the factory relies on stateless `store: false` and encrypted reasoning replay rather than server-side conversation chaining.
- Bedrock rejects any non-empty `request_options`.
- Codex rejects any `request_options` (thinking is translated to a CLI config override by the factory, not by user-supplied options).

`agent.max_tokens` defaults (`max_tokens` for Anthropic, `max_output_tokens` for Responses, `max_completion_tokens` for `openai` Chat Completions — or `max_tokens` unless `max_completion_tokens` already present for non-`openai` Chat Completions, `generationConfig.maxOutputTokens` for Gemini, `options.num_predict` for Ollama) are inserted with `.entry(...).or_insert(...)` or equivalent checks so **an explicit `request_options` value overrides `agent.max_tokens`** (`factory.rs:123–175`). Bedrock receives `agent.max_tokens` directly via builder.

`api_key_header` applies to **Chat Completions (`openai`/`openai-compatible`) and Responses (`openai-responses`)** adapters (`factory.rs:227–235,277,293`). It is rejected for Anthropic, Google, Ollama and Bedrock. Note: the runtime error string at `factory.rs:233` still says `"api_key_header applies to Chat Completions providers"` even though Responses is accepted — stale error wording tracked as a P2 hygiene item in `WORK.md`. `docs/providers.md` and `request_options` doc comment on `ProviderConfig` are authoritative on scope.

### Changing provider/agent settings over RPC

`providers.configure` and `agent.configure` apply to the **next agent request** without restarting the gateway process (`control.rs`) and persist atomically to the config JSON file when `config_path` is known (`settings.rs` `RuntimeSettings::persist`).
- `agent.configure` takes `{ "agent": { ... }, "browser_enabled"?: bool }`. Accepted `agent` keys are **only**: `access`, `coding_mode`, `thinking`, `max_tokens`, `max_rounds`, `context_tokens`, `response_timeout_secs`, `tool_allow`, `tool_deny`, `exec_approval_required`. Passing `model` (or any other key) to `agent.configure` fails with `Unknown agent setting`. To change the global model via WS, pass `"model"` in `providers.configure` or edit config; per-session model changes use `sessions.patch`.
- `providers.configure` takes `{ "name": "<provider>", "provider": { ... }, "model"?: "<name>/<model>" }` (`settings.rs:135–199`). `name` must be 1..64 ASCII letters/digits/`-`/`_`. `provider` accepts only `base_url`, `api_key`, `api_key_env`, `api_key_header`, `auth_required`, `api_format`, `region`, `request_options`. An empty string `api_key: ""` keeps the saved key (masked form round-trip); explicit `null` removes it. Optional top-level `model` sets `agent.model` but must parse as `provider/model` whose provider part equals `name`. The merged config is validated with `validate_config` before save. `config.get` returns the full runtime config snapshot with secret values (`api_key`, `token`, `password`, `secret`, etc.) replaced by `"[redacted]"`.

## OpenAI Responses and explicit thinking

The default `openai/<model>` route uses `/v1/responses`, local function calls and stateless encrypted reasoning continuation (`store: false`, `include: ["reasoning.encrypted_content"]`, tools sent with `strict: false` — see `responses.rs`). Only completed provider items (`response.output_item.done`) are persisted for reasoning replay; `response.incomplete`, `response.failed` and unterminated streams return errors and never emit `Done`. If `response.completed` carries output items without prior text deltas, text is emitted from the final completed output rather than fabricated earlier deltas (verified by `tests/responses_protocol.rs`). To use Chat Completions for `openai/*`, set `providers.openai.api_format` to `"openai"`.

`ThinkingLevel` JSON/CLI strings (`#[serde(rename_all = "lowercase")]`, `ThinkingLevel` in `waseemos-types/src/session.rs`) are exact: **`"off"`, `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`** (`"xhigh"` maps to `ExtraHigh`). Precedence: per-request `--thinking` / `agent.send.thinking` / `agent.send` thinking param overrides session `thinking_level` override — specifically `run_message_inner` sets effective thinking from request `thinking` if present, otherwise session `thinking_level`, otherwise global `config.agent.thinking` (see `runtime.rs:312`); `sessions.patch` with `"thinking": null` clears the session override, and setting `config.agent.thinking` to `null` leaves native provider/request defaults.

Provider mappings (`thinking.rs`):
- OpenAI Responses: `reasoning.effort` = `"none"` (`off`), `"minimal"`, `"low"`, `"medium"`, `"high"` or `"xhigh"`.
- Chat Completions when `api_format == "openai"` (including `provider == "openai"` Chat Completions): top-level `reasoning_effort`. `openai-compatible` custom providers with `api_format: "openai-compatible"` are **not** mapped: no field is sent and the provider's native default applies, so a global default such as `agent.thinking = "high"` never breaks OpenRouter or another generic endpoint; use `request_options` for provider-specific reasoning fields.
- Ollama: `think: true` for all non-`off` levels (`off` sends `think: false`).
- Codex: `-c model_reasoning_effort=` with `none`/`minimal`/`low`/`medium`/`high`/`xhigh`; the official CLI validates the level against the selected model's supported reasoning levels (the live account catalog advertises `xhigh` and above) and reports unsupported combinations itself.
- Anthropic: `off` sends `{"type":"disabled"}`; otherwise if `request_options.thinking.type == "adaptive"` sets `output_config.effort` (`minimal`/`low`→`low`, `medium`→`medium`, `high`→`high`, `xhigh`→`max`); else sends `thinking: {"type":"enabled","budget_tokens":...}` and rejects if budget ≥ output-token limit.
- Gemini: writes `generationConfig.thinkingConfig`. For models starting with `gemini-2.5` (or `level == off` on any mapped Gemini model — note `off` inserts `thinkingBudget: 0` and removes `thinkingLevel`), sets `thinkingBudget` from level budget (0 for `off`); for `gemini-3*`/`gemini-4*` non-`off` levels sets `thinkingLevel` (`xhigh` rejected); other Gemini model names fail with `"This Gemini model has no configured thinking mapping; use native request_options"`.
- All other formats (`bedrock`, `openai-compatible` without `openai` `api_format`): no generic field is sent; the provider's native default applies (configure native reasoning through `request_options`).

Native API model-specific restrictions still apply (for example an API may reject `effort: "none"`/`"xhigh"` on a specific model, or reject `thinkingBudget: 0` on an always-thinking Gemini 3 model). No generic toggle promises that an always-thinking model can disable reasoning.

**Chat Completions reasoning streams:** the Chat Completions adapter (`openai.rs`, used by `openai` Chat Completions and every `openai-compatible` preset such as `openrouter`, `together`, `groq`, `deepseek`, `mistral`, `xai`) surfaces provider reasoning text as `ThinkingDelta` → `agent.thinking` (rendered as the "Thinking…" indicator in the Web UI/TUI; the answer itself still arrives only through `agent.delta`). Both wire shapes are read: `delta.reasoning_content` (DeepSeek/Qwen style) and `delta.reasoning` (OpenRouter / NVIDIA NIM style, where the reasoning arrives in a separate field while `delta.content` stays empty until reasoning finishes). Empty reasoning strings are ignored and the two fields are never concatenated or mixed into the answer text. Models that reason by default and can be switched off per provider are controlled through `request_options` (for example OpenRouter `"request_options": {"reasoning": {"enabled": false}}`); `agent.thinking` itself is a no-op for generic `openai-compatible` providers (see above).

## Codex official CLI sign-in and model inference

`waseemos_providers::login` runs the official Codex CLI executable resolved via `WASEEMOS_CODEX_PATH`, then newest `%LOCALAPPDATA%\OpenAI\Codex\bin\*\codex.exe` on Windows, else `codex` on PATH (`login.rs`). `codex login status` has a 10s timeout; `codex login` runs with up to 600s timeout and is killed on drop/timeout. It never reads or exports Codex auth tokens.

`waseemos_providers::codex::CodexProvider` (`api_format: "codex"`, default for the `codex` prefix) is the real inference adapter: each request first checks `codex login status` and fails with an actionable auth error when signed out, then runs `codex exec --json --color never --skip-git-repo-check --ephemeral -s read-only -m <model> -` with the serialized conversation on stdin (system prompt plus `User:`/`Assistant:`/`Tool:` transcript; tool calls/results rendered as text). JSONL events are streamed live: `item.updated`/`item.completed` `agent_message` text becomes suffix `TextDelta`s (no duplication), completed `reasoning` items become `ThinkingDelta`s, `turn.completed` yields real `Usage` then `Done`. Transient `error` events the CLI emits while retrying a dropped upstream connection ("Reconnecting... n/5", observed live) are tolerated — the turn can still complete; only `turn.failed`, non-JSON output, a process exit without a completed turn, non-zero exits and the 600s turn cap produce bounded secret-free errors (the latest transient message is included in failure detail). The CLI runs its own internal agent loop in a read-only sandbox; WaseemOS never re-executes CLI-side tool activity and passes no WaseemOS tools to it. Image attachments are rejected with an explicit error (text-only adapter). `api_key`, `api_key_env`, `api_key_header`, `base_url`, `region` and `request_options` are rejected for `codex` — account access is exclusively the official CLI sign-in. Explicit thinking maps to `-c model_reasoning_effort="<none|minimal|low|medium|high|xhigh>"`; the CLI itself rejects levels the selected model does not support.

On the gateway:
- TUI **F11** calls `waseemos_providers::login::{login,status}` directly in-process (`tui/actions.rs`); the provider form lists `codex` from the catalog like any other protocol.
- Gateway `LoginController` (`gateway/src/login.rs`) tracks login as a background task (`start` returns immediately with `{"running":true,...}`; `status` reports `login_running`/`signed_in`/`signed_out`).
- `control.rs::control_rpc` implements `auth.status`/`auth.login` (requiring `"provider":"codex"`), and `ws_handler::dispatch` routes them, so Web UI `#codex-status` / `#codex-login` work over `/ws` (`W-P0-01`, CLOSED; verified by `crates/waseemos-gateway/tests/auth_rpc.rs` and real binary smoke).
- `providers.list` includes a `codex` row with `account_signed_in` reflecting the real CLI login state; the Web UI shows `SIGNED IN` / `SIGN-IN REQUIRED` and, once signed in, opens the codex editor so a model ID can be selected (`W-P1-26`, verified by `crates/waseemos-providers/tests/codex_exec.rs`, `crates/waseemos-gateway/tests/codex_catalog.rs` and `verification/verification-codex-integration.json`).

Consumer Antigravity account wrapping is not implemented. Qwen can use local Ollama or a compatible API; no discontinued free OAuth flow is advertised.

## Verification

```powershell
cargo test -p waseemos-providers --all-targets --locked
cargo run -p waseemos-providers --example provider_probe --locked -- ollama/qwen3:0.6b
# Optional config file path as second argument after --:
cargo run -p waseemos-providers --example provider_probe --locked -- <provider/model> <config.json>
```

`provider_probe` (`crates/waseemos-providers/examples/provider_probe.rs`) loads `io::load_config(config_path)` or `io::load_default_config()` and does **not** call `io::apply_env_overrides` (`WASEEMOS_MODEL` is therefore not applied by the probe; the model is the required first positional argument `provider/model`, and an optional config JSON path is the second argument). It constructs the real provider via `create_provider` and calls `chat_stream` with fixed system prompt `"Answer briefly."`, fixed user prompt `"What is 7 plus 8? Answer with just the number."` and an **empty tool list (`tools: &[]`)**. Text deltas go to stdout; `Usage` events (`usage: input=... output=...`) go to stderr. It exits non-zero unless it observes `Done` **and** `!text.trim().is_empty()`. It does not assert the literal reply `15`, and because it passes no tools it **does not prove tool-calling support** for that provider.

`tests/protocol_streams.rs` (8 tests) and `tests/responses_protocol.rs` (3 tests) exercise real `reqwest` HTTP/SSE/NDJSON clients against local loopback TCP fixtures with byte-fragmented chunks. They prove request headers (`x-api-key` for Anthropic, `x-goog-api-key` for Gemini, custom `api_key_header` replacing `authorization`), `request_options` merging (`temperature`), usage accounting (Anthropic `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`; Gemini `candidatesTokenCount + thoughtsTokenCount`), error detection on premature Ollama EOF and `done_reason: "length"`, refusal-delta handling, OpenRouter-style `delta.reasoning` → `ThinkingDelta` (with empty `content`/`reasoning` chunks ignored and the answer text kept separate), complete `response.output_item.done` reasoning capture and error handling for `incomplete`/`failed`/unterminated Responses streams. **They are local wire fixtures, not live hosted-model compatibility tests.** No non-fixture automated test suite exists today for Anthropic, OpenAI, Gemini or other hosted providers (only the manual `provider_probe` tool). Only Ollama has an opt-in automated live test: `crates/waseemos-gateway/tests/live_ollama.rs` (`#[ignore]`, run explicitly with a real Ollama model via `WASEEMOS_LIVE_MODEL`, default `ollama/qwen3:0.6b`).

Protocol references:
- [Ollama Windows installation](https://github.com/ollama/ollama/blob/main/docs/windows.mdx)
- [Ollama API](https://docs.ollama.com/api/introduction)
- [Groq API](https://console.groq.com/docs/api-reference)
- [DeepSeek API](https://api-docs.deepseek.com/)
- [Mistral migration](https://docs.mistral.ai/resources/migration-guides)
- [OpenRouter](https://openrouter.ai/docs/quickstart)
- [Together compatibility](https://docs.together.ai/docs/inference/openai-compatibility)
- [xAI API](https://docs.x.ai/developers/rest-api-reference/inference)
- [OpenAI Responses API](https://developers.openai.com/api/reference/resources/responses/methods/create)
- [Responses streaming events](https://developers.openai.com/api/reference/resources/responses/streaming-events)
- [Anthropic thinking](https://platform.claude.com/docs/en/build-with-claude/extended-thinking)
- [Gemini thinking](https://ai.google.dev/gemini-api/docs/generate-content/thinking)
