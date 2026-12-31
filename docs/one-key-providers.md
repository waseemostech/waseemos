# One-key providers: automatic setup, live model lists and model switching

`W-P2-11` makes an API key the only required input on the AI providers page. The
gateway detects the provider from the key shape, fills base URL, wire protocol,
environment-variable name and auth flag from a built-in preset, verifies the key
against the provider's own API, fetches the live chat-model list, selects the
best model, persists `agent.model`, and switches to the next live model
automatically when the active one is rate-limited or unavailable.

Nothing in this flow invents model names: every model returned by the gateway
was listed by the provider itself, and ranking only reorders fetched IDs.

## 1. Built-in presets (`waseemos-providers/src/discovery.rs`)

| Provider | Label | Base URL | Wire protocol (`api_format`) | Key env var | Auth | Detectable key prefixes |
| --- | --- | --- | --- | --- | --- | --- |
| `openai` | OpenAI | `https://api.openai.com/v1` | `openai-responses` | `OPENAI_API_KEY` | yes | `sk-proj-`, `sk-svcacct-`, `sk-admin-`, `sk-` |
| `anthropic` | Anthropic Claude | `https://api.anthropic.com` | `anthropic` | `ANTHROPIC_API_KEY` | yes | `sk-ant-` |
| `google` | Google Gemini | `https://generativelanguage.googleapis.com/v1beta` | `google` | `GEMINI_API_KEY` | yes | `AIza` |
| `groq` | GroqCloud | `https://api.groq.com/openai/v1` | `openai-compatible` | `GROQ_API_KEY` | yes | `gsk_` |
| `openrouter` | OpenRouter | `https://openrouter.ai/api/v1` | `openai-compatible` | `OPENROUTER_API_KEY` | yes | `sk-or-v1-`, `sk-or-` |
| `cerebras` | Cerebras | `https://api.cerebras.ai/v1` | `openai-compatible` | `CEREBRAS_API_KEY` | yes | `csk-` |
| `deepseek` | DeepSeek | `https://api.deepseek.com` | `openai-compatible` | `DEEPSEEK_API_KEY` | yes | — (select explicitly) |
| `mistral` | Mistral AI | `https://api.mistral.ai/v1` | `openai-compatible` | `MISTRAL_API_KEY` | yes | — (select explicitly) |
| `together` | Together AI | `https://api.together.xyz/v1` | `openai-compatible` | `TOGETHER_API_KEY` | yes | `tgp_v1_` |
| `xai` | xAI Grok | `https://api.x.ai/v1` | `openai-compatible` | `XAI_API_KEY` | yes | `xai-` |
| `lmstudio` | LM Studio (local) | `http://127.0.0.1:1234/v1` | `openai-compatible` | `LMSTUDIO_API_KEY` | no | — |
| `ollama` | Ollama (local) | `http://127.0.0.1:11434` | `ollama` | `OLLAMA_API_KEY` | no | — |

Detection (`detect_preset`) trims the key, ignores keys shorter than 8
characters and picks the **longest matching prefix**, so `sk-or-v1-…` resolves
to OpenRouter, `sk-ant-…` to Anthropic and a plain `sk-…` key is tried against
OpenAI (whose own API still has to accept it). Keys that match no prefix
(DeepSeek, Mistral, custom gateways) require an explicit `provider` selection or
the Advanced settings form.

## 2. Live model discovery

`fetch_models(provider, base_url, format, api_key)` performs one bounded
(30 s timeout, `waseemos-provider-discovery/0.1` user agent) GET against the
provider's official model-list endpoint:

| Protocol | Request |
| --- | --- |
| `anthropic` | `GET {base}/v1/models?limit=1000` with `x-api-key` and `anthropic-version: 2023-06-01` (a base URL already ending in `/v1` is not doubled) |
| `google` | `GET {base}/models?pageSize=1000` with `x-goog-api-key` |
| `ollama` | `GET {base}/api/tags` (no auth header for the `ollama` preset; Bearer otherwise) |
| everything else | `GET {base}/models` with `Authorization: Bearer` |

Response parsing (`parse_models`) reads `data[].id`/`name`, a bare array, or
`models[]`; Gemini entries are filtered to those whose
`supportedGenerationMethods` contains `generateContent` and the `models/` prefix
is stripped; Ollama entries use `models[].name` or `models[].model`.

Error handling:

- `401`/`403` → `"<Label> rejected the API key (HTTP 401). Check that the key is active and belongs to <Label>."`
- `429` → `"<Label> rate-limited the model list request (HTTP 429). Wait a moment and try again."`
- other non-success → `"<Label> model list request failed (HTTP <code>): <detail>"` where the detail is secret-scrubbed (`scrub_secrets`) and bounded to 200 bytes.
- transport failure → `"Could not reach <Label> to list models: <scrubbed error without URL>"`.
- empty chat list → `"<Label> returned no usable chat models for this key"`.

Non-chat models are filtered out before ranking: embeddings, whisper/TTS,
speech/transcribe, DALL·E/Imagen/Sora/Veo/Lyria, moderation, rerank, guard,
realtime, audio, image/video generators, `babbage` and `davinci`.

### Deterministic ranking (`rank_models`, `pick_default`)

`rank_models` never adds a model. It deduplicates, drops non-chat IDs, keeps the
provider's own order for local/unknown providers (`ollama`, `lmstudio`) and for
hosted presets sorts by `(model_score, id)` where `model_score` is:

1. a per-provider family score (`family_score`): preferred current families
   first (for example OpenAI `gpt-5` → 0, `gpt-4.1` → 8, `gpt-4o` → 12, `o4` →
   16, `o3` → 18, `o1` → 26, `gpt-4` → 45, `codex` → 55, `gpt-3.5` → 75;
   Anthropic Claude 20; Gemini 3 → 0 and earlier Gemini families in order;
   Groq `llama-3.3-70b-versatile` → 0, `gpt-oss-120b` → 4, then Kimi/Qwen/
   DeepSeek/Llama-3.1-8B; similar tables for Cerebras, OpenRouter, DeepSeek,
   Mistral, Together, xAI; unknown families 90);
2. penalties for unstable or small variants: preview/experimental/exp-/alpha/
   beta/deprecated/legacy `+80`, `nano` `+30`, `mini`/`lite`/`tiny` `+18`,
   `haiku` `+20`, `flash-lite` `+25`, `flash` `+5`;
3. bonuses for stronger variants: `opus` `-15`, `sonnet` `-4`, `pro` `-5`,
   `thinking`/`reasoner` `+8`, `coder`/`codestral` `+15`;
4. Anthropic subtracts `round(version × 6)` so newer Claude versions win;
   OpenRouter `:free` variants and Together `:free`/`-free` variants get `-200`,
   a decisive bonus that outranks **every** paid model, including families
   absent from the score table (unknown families start at 90). Live OpenRouter
   lists paid Claude/GPT models first and free NVIDIA/Gemma/GLM models far
   below; without this bonus the auto-pick chose a paid model that failed with
   `402 Payment Required` on a key without credits.

`pick_default` returns the first ranked model.

## 3. RPCs

### `providers.models`

Params: `{provider, api_key?, base_url?}`.

- `provider` is required.
- Base URL precedence: `base_url` param → `providers.<provider>.base_url` →
  preset default. A provider that is neither a preset nor configured fails with
  `"Unknown provider '<name>': choose a known provider or configure providers.<name>.base_url first"`.
- Protocol precedence: configured `api_format` → built-in per-name default
  (`anthropic`, `openai`, `google`/`gemini`, `ollama`, `bedrock`, `codex`) →
  preset → `openai-compatible`.
- Key precedence: `api_key` param → `providers.<provider>.api_key` → the
  provider's env var (the configured `api_key_env`, else `<PROVIDER>_API_KEY`;
  `google` and the quota catalog's `gemini` alias share credentials) → the
  encrypted free-tier vault (`QuotaRouter::resolve_provider_key`).
- Wrong-field self-repair: at gateway start, values that are API keys but sit in
  `agent.model` or `providers.<name>.api_key_env` are moved into the matching
  `providers.<name>.api_key`, the env field is restored to a valid variable name,
  and a real model is selected (persisted catalog → live discovery → local
  Ollama → OpenRouter's listed `auto` router). The previous file is kept as
  `<config>.pre-repair.bak`; repair messages never contain key material.
- Invalid values are rejected by `validate_config`: key-shaped model IDs (also in
  `router.candidates`, `router.fallback`, `agents.model_aliases`), non-env
  `api_key_env` values, and `api_key` values containing whitespace.

Result: `{provider, base_url, api_format, models, recommended, count, source:"live"}`.
The ranked list is cached in the router and persisted to
`<data_dir>/model-catalog.json` for automatic failover. The key is never
returned.

### `providers.autoconfigure`

Params: `{api_key, provider?, model?, base_url?}`.

1. Validates the key: at most 4096 characters and no whitespace
   (`"API key must be a single line without spaces"`).
2. Resolves the preset: an explicit `provider` (anything other than `"auto"`)
   must be a known preset, otherwise
   `"Unknown provider '<name>': use a supported provider or the Advanced section for a custom endpoint"`;
   without a provider the key must be non-empty (`"Paste an API key to connect a provider"`)
   and detectable (`"Could not detect the provider from this key shape. Pick the provider explicitly or use Advanced settings."`).
   Presets that require auth reject an empty key with `"Paste your <Label> API key to connect"`.
3. Validates the base URL with the same endpoint rules as `providers.configure`.
4. Fetches and ranks the live model list; the key is verified by the provider's
   own API in this step.
5. Chooses the model: an explicit `model` must appear in the live list, otherwise
   `"Model '<model>' is not in the live <Label> model list (<n> models available)"`;
   without one, `pick_default` selects the best ranked model.
6. Writes `providers.<preset>` with `api_key`, `base_url`, `api_format`,
   `api_key_env` and `auth_required`, sets `agent.model` to
   `<provider>/<model>`, runs `validate_config`, saves the config atomically and
   updates live settings for the next request.

Result: `{saved:true, provider, label, base_url, api_format, model, model_source:"auto"|"requested", recommended, models, count, applies_to:"next agent request"}`.
The key is never echoed back. Failed calls leave the config untouched.

Both RPCs are live over `/ws` (`Method::ProvidersModels`,
`Method::ProvidersAutoconfigure` in `waseemos-gateway/src/protocol.rs`,
`LIVE_METHODS` length 57) and routed through `GatewayState::control_rpc`.

## 4. Automatic model switching

- **Catalog cache (`QuotaRouter`):** `cache_models(provider, &[String])` stores
  the ranked list in memory and persists `model-catalog.json` (atomic temp-file
  rename, parent directories created) when the router was built with
  `with_catalog(path)`; `cached_models(provider)` reads it back and
  `fallback_models(provider, exclude, limit)` returns up to `limit` qualified
  `provider/model` candidates other than the active model. **Free-tier models
  are always tried first:** when the excluded (active) model is a
  provider-listed free model (`:free` on OpenRouter, `-free` on Together),
  `fallback_models` keeps only other free-tier models of that provider. A
  free key therefore never wanders into paid models, which would only fail with
  a misleading `402 requires more credits` and hide the real free-model error.
  When the active model is a paid one, free-tier models of that provider come
  first and the remaining ranked models follow, so a paid model that fails
  with `402` on a low-balance key still falls back to a model that runs.
  The runtime builds the router with `<data_dir>/model-catalog.json`.
- **Routed provider (`waseemos_providers::create_routed_provider`):** builds the
  primary provider (which must succeed) plus up to three distinct same-provider
  fallbacks from the cache whose construction succeeds (at most four candidates
  total). With a single candidate the raw provider is returned; otherwise a
  `FailoverProvider` wraps them.
- **Failover rule (`FailoverProvider::chat_stream`):** starts at the currently
  active candidate and, when a call fails **before streaming** with an error for
  which `is_model_failover_error` is true — HTTP status 429, 402, 404, 400, 500,
  502, 503, 504 or 529 (matched on the status code inside `API error (<code> <reason>): …`) or messages
  containing `rate_limit`, `rate limit`,
  `model_not_found`, `model not found`, `does not exist`, `is not supported`,
  `overloaded`, `temporarily unavailable`, `error sending request`, `connection
  refused`, `connection reset`, `timed out` — retries the next candidate. On
  success the active index moves to the candidate that served the request.
  Authentication failures (401/403 and auth messages) are never retried on
  another model. When every candidate of a multi-model route fails with a
  retryable error the run reports
  `"<provider>: no model candidate could serve the request"`; a single-model
  route (or a non-retryable failure) surfaces that candidate's own error.
- **Runtime (`runtime.rs`):** every run builds the routed provider with
  `fallback_models(&model.provider, &model.model, 3)`. After a successful run the
  provider outcome is recorded for the quota router and, when the active model
  changed and the request did **not** pin an explicit `model`, the new
  `<provider>/<model>` is persisted as `agent.model` via
  `RuntimeSettings::set_model` (validation errors are logged and do not fail the
  completed turn).
- **Scope:** failover stays within the same provider; cross-provider routing for
  `agent.model: "auto"` remains the free-tier quota router's job
  ([free-tier-router.md](free-tier-router.md)).

## 5. Web UI

The **AI providers** page (`crates/waseemos-web/assets/index.html`,
`features/providers.js`, styles in `styles/base.css` + `styles/design.css`) is
laid out to fit a 1366×768 laptop viewport without page scrolling:

- **Title row** — `One key. Everything else is automatic.` plus the
  **＋ Custom endpoint** button that opens Advanced settings.
- **Summary strip** — four compact chips: active model, keys configured, ready
  providers as `ready of total` (e.g. `7 of 16`), and auto-switch state taken
  from the real model-list state (`On · 9 live models`, `On · checking live list…`,
  `On · live list unavailable`, `On · no live list yet`).
- **Quick connect** — provider selector defaulting to *Auto-detect from key*, a
  single API key field and **Connect & auto-configure** (`providers.autoconfigure`).
  A three-line hint lists what happens automatically. Success replaces the hint
  with a four-step checklist (provider detected → key verified and models fetched
  → best/requested model selected → saved) and a result banner. Failures hide
  the green hint list (it only describes the happy path) and render the server's
  scrubbed message inline in an error banner plus a toast; the key stays in the
  field so it can be corrected. Editing the key or changing the provider clears
  the stale result and restores the hints.
- **Live models** — a single-line active-model card (model ID + `AUTO-SWITCH ON`
  / `NOT READY` pill), a filter box, **↻ Refresh list** (`providers.models`) and
  up to five live model rows with `ACTIVE` / `RECOMMENDED` badges and a
  **Use model** button that calls `providers.configure` with `model` to switch.
  The header tag always matches the rows below it: `9 LIVE MODELS` (`1 LIVE MODEL`
  singular) for an unfiltered list that fits, `5 OF 9 MODELS` when the list is
  capped at five rows or narrowed by the filter, `NO MATCH` when the filter
  matches nothing, and `UNAVAILABLE` / `NOT LOADED` when no live list is loaded.
  The list refreshes silently when the page loads for a configured provider.
- **Advanced settings** — a collapsed `<details>` holding the Codex/ChatGPT
  official-account card, the provider cards and the full manual editor (provider
  identifier, model ID, base URL, wire protocol, key env var, API key, auth
  checkbox, **Save connection**, **Test with real model**). All original element
  IDs and handlers are retained.
- **Uniform controls** — every button shares one size system (40 px default,
  36 px toolbar controls, 34 px top-bar controls, 26 px row actions), form
  labels are 12.5 px semibold text tokens, help text is 12 px muted (contrast
  ≥ 5.5:1 in both themes), inputs render at 14 px with a visible focus ring, and
  status pills use semantic classes (`tag positive`, `tag warn`, `tag accent`,
  `tag neutral`). The grid collapses to one column below 1100 px and 760 px.

### Viewport fit across every tab

The final `styles/design.css` pass makes **every** tab open fully inside a
1366×768 laptop viewport with no page-level scroll (verified live at
1366×768, 1280×720 and the stricter 1342×676 content area of a 1366×768
headless Edge window). Pages never hide content: genuinely unbounded lists
scroll inside their own bounded panel instead.

| Tab | Fit treatment |
| --- | --- |
| Chat | Sidebar chat list keeps at least one full row (`min-height: 34px`) and scrolls so the runtime status block and version stay visible; composer layout unchanged |
| Overview | Compact hero (150 px wordmark), tighter metric stack, provider list and recent activity bounded to 90 px with internal scroll |
| AI providers | Quick connect + live models grid and collapsed Advanced settings already fit exactly |
| Free quota | Two-column vault/quota grid; opened by `#quota` deep link like every other tab |
| Plugins | One-click bundled pack catalog with a bounded scroll area above the installed cards; local-folder and Git forms live under a collapsed Advanced install disclosure |
| Adapters & connections | Compact summary cards, 3-column catalog with all facts kept, catalog scrolls inside its bounded panel |
| Automation / Workspace files / Activity | Already fit; unchanged |
| Settings | Two-column layout (Gateway + Browser interface, Active configuration + Coding agent); raw configuration JSON bounded to 96 px with internal scroll; agent form uses 3 compact columns |

The sidebar was also compacted (nav padding 7 px, 34 px New chat button,
30 px session selector) so the bottom status block is never clipped at
1366×768. The quick-connect hint checkmark uses the CSS escape `\2713`
(real `✓` glyph) instead of a mojibake character.

### Short laptop windows (≤ 700 px viewport height)

A maximized browser on a 1366×768 screen leaves roughly 650 px of viewport
height after the taskbar and browser chrome. A `@media (max-height: 700px)`
block in `styles/design.css` compacts the sidebar further (nav items 5 px
padding, 32 px New chat, tighter section spacing, chat list `min-height: 34px`)
and tightens the three tallest tabs — Overview (smaller hero art, 72 px
provider/activity lists, tighter metrics), Free quota (7 px quota rows, compact
vault form) and Settings (70 px raw configuration view, 31 px agent inputs) —
so **all ten tabs still open without page scroll** at 1366×650 and 1280×650.

Inside **Advanced settings** the provider-card picker is bounded to
`min(600px, 100dvh - 190px)` and scrolls internally, so opening Advanced does
not stretch the page by the full sixteen-provider list (open page height
1851 px → 1385 px at 1366×768).

## 6. Security notes

- API keys are stored only in the gateway's local configuration (or the
  encrypted vault when set through the Free quota page), are never returned by
  `providers.models`, `providers.autoconfigure` or `providers.list`, and are
  scrubbed from every discovery error message together with the URL.
  `providers.list` reports `key_configured` and `key_source`
  (`config`/`environment`/`vault`/`none`) truthfully, including vault keys.
- The encrypted vault works without manual setup: `WASEEMOS_VAULT_PASSPHRASE`
  wins when set, otherwise a random 256-bit passphrase is generated once into
  `<data_dir>/vault.passphrase` with owner-only permissions (0600 on Unix).
- The key is sent only to the base URL resolved for the selected/detected
  provider; `validate_endpoint` rejects plaintext non-loopback endpoints when
  credentials are involved.
- Discovery requests are bounded to 30 seconds and error bodies to 200 bytes;
  the Web UI RPC client gives `providers.models` and `providers.autoconfigure` a
  60 s idle deadline so large, slow model lists (OpenRouter's `/models` is
  several hundred kilobytes) do not time out in the browser first.

## 7. Tests and evidence

- `crates/waseemos-providers/src/discovery.rs` unit tests: key-prefix detection
  (longest prefix wins), preset completeness, payload parsing per protocol,
  chat filtering/ranking, official endpoint paths.
- `crates/waseemos-providers/tests/provider_discovery.rs` (labelled `MOCK`
  loopback axum fixtures): Groq/Google/Anthropic/Ollama model lists with their
  real auth headers and ranking order, 401 scrubbing with a canary key, 429
  failover to the next model with active-model tracking, 401 not retried, and
  catalog persistence/reload.
- `crates/waseemos-gateway/tests/providers_auto.rs` (real `/ws` gateway +
  `MOCK` `/v1/models`): `providers.models`, `providers.autoconfigure` auto-detect,
  `providers.list` reflection, on-disk `agent.model`, explicit model selection,
  unknown model rejection, wrong-key rejection without config changes, empty
  key and unknown-provider errors.
- `crates/waseemos-gateway/tests/protocol_sync.rs`: 57 live methods.
- Node wiring tests in `scripts/tests/ui_control_wiring_test.mjs` (11 tests; 16
  across the three Node suites) assert the Quick connect form, advanced field
  retention, the two RPC literals, the model-switch handlers, the hash deep-link
  and viewport-fit stylesheet contract, and the state-truthfulness contract
  (model count tag, summary chip states, hints reset on error/edit, short-window
  stylesheet rules).
- **Second-pass live audit (2026-12-31):** re-ran the full Edge CDP audit against
a running gateway: 10 tabs × dark/light at 1366×768 plus 1280×720, 1536×864,
1440×900, 1366×650 and 1280×650 — 0 console errors, 0 failed requests, 0 clipped
labels/tags/selects, 0 overlapping controls, 0 horizontal overflow, every tab
fits. Fixed in this pass: filtered model count tag, static auto-switch chip,
green hints left visible next to a failure, clipped sidebar chat row and
Overview/Free quota/Settings overflow at 650 px height, unbounded provider list
inside Advanced. The quick-connect failure path was exercised over the real
network with a deliberately invalid `sk-proj-…` key (OpenAI 401: sanitized
message shown inline and as toast, key not echoed, config untouched) and the
chat error path was exercised live (inline error message, context bar, layout
stays 708/708).
- Evidence: `verification/verification-one-key-providers-ui-2026-12-31.json`.
