# TASK — One-key provider onboarding, automatic model switching & Web UI refresh (`W-P2-11`)

Goal: the user pastes **only an API key**. WaseemOS detects the provider, fills in
base URL / wire protocol / env-var name, verifies the key against the provider's
own API, fetches the live model list, picks the best model automatically, and
switches models automatically when the active one is rate-limited or unavailable.
Manual environment/model/URL fields move behind an optional "Advanced" section,
and the whole Web UI is refreshed so labels, statuses and cards are readable,
modern and never clipped.

Status legend: `[ ]` pending · `[~]` in progress · `[x]` done.

## Step 1 — Audit and plan

- [x] Inventory current provider form fields and statuses (`features/providers.js`, `index.html`, `styles/*.css`).
- [x] Record concrete UI defects (dim/low-contrast labels, cramped inputs, mono-heavy 1990s look, clipped panel headings, unclear status pills, footer noise).
- [x] Record backend gaps: no key→provider detection, no live `/models` fetch, no automatic model selection/failover, manual `agent.model` editing required.

## Step 2 — Backend: provider detection, live model discovery and ranking

- [x] New `crates/waseemos-providers/src/discovery.rs`:
  - [x] `PROVIDER_PRESETS` (label, base URL, wire protocol, env var, auth flag, console URL, key prefixes) for OpenAI, Anthropic, Google Gemini, Groq, OpenRouter, Cerebras, DeepSeek, Mistral, Together, xAI, LM Studio and Ollama.
  - [x] `detect_preset(api_key)` using longest-prefix match (`sk-or-v1-`, `sk-ant-`, `sk-proj-`, `sk-`, `gsk_`, `AIza`, `csk-`, `xai-`, `tgp_v1_`).
  - [x] `fetch_models(...)` against official endpoints: OpenAI-compatible `/models`, Anthropic `/v1/models`, Gemini `v1beta/models` (filtering `generateContent`), Ollama `/api/tags`; 8 s timeout; secret-scrubbed bounded errors.
  - [x] Chat-model filter + deterministic ranking (never invent model names; only reorder fetched IDs) and `pick_default`.
  - [x] Unit tests for detection, parsing, filtering/ranking.

## Step 3 — Backend: automatic model switching

- [x] `factory.rs`: `create_routed_provider(config, primary, fallbacks)` returning a `FailoverProvider` that transparently retries the next available model when the primary call fails before streaming (429/402/404/400-model/5xx/transport) and exposes the active model.
- [x] `QuotaRouter` model cache (`cache_models`, `cached_models`, `fallback_models`, public key resolution for discovery).
- [x] Runtime uses the routed provider with fallback models from the cache, records provider outcomes and persists the switched `agent.model` after a successful failover (`RuntimeSettings::set_model`).
- [x] Integration tests (labelled MOCK local HTTP fixtures) for 429 → next model success and for autoconfigure.

## Step 4 — Backend: RPCs and persistence

- [x] `providers.models` — live model list for a provider (key from param, config, env or vault); caches into the router.
- [x] `providers.autoconfigure` — `{api_key, provider?, model?, base_url?}`: detect/validate provider, verify key, fetch models, choose best (or requested) model, persist provider config + `agent.model`, return model list. Never returns the key.
- [x] Protocol enum/ALL/as_str/parse/`LIVE_METHODS` (55 methods), `ws_handler` dispatch, `control.rs` handlers, `protocol_sync` count + README table.
- [x] Config/validation unchanged for existing keys; strictness test still passes.

## Step 5 — Web UI: one-key provider onboarding

- [x] Replace the default provider editor with a **Quick connect** card: optional provider selector (default "Auto-detect"), single API key input, primary button "Connect & auto-configure".
- [x] Step-by-step live status (detecting → verifying → fetching models → choosing model → saved) with readable text.
- [x] Connected provider card: provider, active model, auto-switch note, model list with one-click switch + refresh, test button.
- [x] Move provider identifier / model ID / base URL / wire protocol / env var / auth checkbox into a collapsed **Advanced** `<details>` for custom/self-hosted endpoints; keep existing element IDs and handlers so wiring tests pass.
- [x] `features/providers.js` rewritten for quick-connect, model switching and auto-refresh of overview/status.

## Step 6 — Web UI: visual refresh and clipping fixes

- [x] Refresh tokens (light + dark): higher-contrast labels/notes, layered surfaces, softer borders, visible focus rings, modern typography scale, input font-size 14 px.
- [x] Restyle sidebar, topbar (model pill), connection pill, cards, buttons, tags/status pills, provider cards, quota table, footer.
- [x] Fix every low-contrast/clipped/overlapping text rule found in the audit (labels, field notes, card meta, tags, model switcher, config view, responsive widths).
- [x] Responsive check at desktop and mobile widths; no horizontal overflow.

## Step 7 — Tests

- [x] Rust: discovery unit tests, providers integration tests (`tests/provider_discovery.rs`), gateway RPC test (`tests/providers_auto.rs`), protocol sync (55).
- [x] Node: extend `scripts/tests/ui_control_wiring_test.mjs` with one-key flow assertions (quick-connect form exists, no required manual model/URL in the default flow, advanced fields retained, RPC literals traced).
- [x] Python: `verify-docs.py`, `check-deps.py`, unit tests.

## Step 8 — Docs and evidence

- [x] `docs/one-key-providers.md` (setup flow, endpoints, ranking rules, failover semantics, UI notes) + README docs row + RPC bullets + method table.
- [x] `WORK.md` W-P2-11 (CLOSED), `STATUS.md`, `ARCHITECTURE.md` counts if changed.
- [x] `verification/verification-one-key-providers-ui-2026-12-31.json` + `verification/README.md`.

## Step 9 — Verify, commit, push

- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
- [x] `cargo test --workspace --all-targets --locked`
- [x] `python scripts/verify-docs.py`, `python scripts/check-deps.py`, `python -m unittest discover -s scripts/tests`, `node --test ...`
- [x] Real browser/headless screenshot check of the providers page (desktop + mobile, dark + light) and fix any visual defect found.
- [x] `git diff --check`, commit and push.

## Step 10 — Follow-up: laptop viewport fit, uniform buttons, every tab visible

User feedback: buttons must be uniform in size and alignment, boxes compact so a
tab opens fully in the window without scrolling, and checks must use laptop-size
screenshots (not mobile).

- [x] Uniform button size system (40 px default, 36 px toolbar, 34 px top-bar, 26 px row actions) and aligned top-bar actions.
- [x] Compact AI providers page to fit 1366×768 exactly (summary strip, quick connect, live models with 5 rows, collapsed Advanced).
- [x] Live Edge CDP measurement of all 10 tabs at 1366×768 against a running gateway (real `/ws`, real embedded assets): found Overview (655/581), Settings (736/581), Plugins (691/581), Adapters (2913/581) overflowing and the sidebar chat list clipped; all fixed — every tab now fits (`mainScrollHeight <= mainClientHeight`, zero horizontal overflow) at 1366×768, 1280×720 and 1342×676.
- [x] Bounded internal scroll panels for unbounded lists: sidebar chat list, overview provider list and recent activity, plugin cards, 3-column adapter catalog, raw configuration JSON.
- [x] Plugins install forms side by side; Settings two-column layout with compact 3-column agent form; long plugin-root tag wraps instead of overlapping.
- [x] Fixed the `#quota` hash deep link (quota tab was missing from the deep-link view list and fell back to Chat).
- [x] Fixed the quick-connect hint glyph (mojibake U+00B9 + "3" → real check mark `\2713`).
- [x] Light and dark themes re-verified at laptop size; no clipped select text (Computer access options shortened to "Full host" / "Workspace only").
- [x] Node wiring test added for hash deep links and viewport-fit stylesheet contract (13/13 Node tests pass).
- [x] Docs/evidence updated (`docs/one-key-providers.md`, `README.md`, `WORK.md`, `STATUS.md`, `verification/verification-one-key-providers-ui-2026-12-31.json`).

## Step 11 — Second-pass complete UI audit (live gateway + Edge CDP)

- [x] Re-ran the full live audit against a running gateway: 10 tabs × dark/light at 1366×768 plus 1280×720, 1536×864, 1440×900, 1366×650 and 1280×650 — 0 console errors, 0 failed requests, 0 clipped labels/tags/selects, 0 overlapping controls, 0 horizontal overflow, every tab fits.
- [x] Fixed the model-panel count tag: a filtered list claimed `1 LIVE MODELS` with zero rows → now `NO MATCH` / `X OF Y MODELS` / singular `1 LIVE MODEL`.
- [x] Fixed the summary strip: `READY PROVIDERS` shows `ready of total` (`7 of 16`) and `AUTO MODEL SWITCH` reflects the real list state (`On · checking live list…` / `On · N live models` / `On · live list unavailable` / `On · no live list yet`) instead of a static label.
- [x] Fixed the quick-connect failure state: green success hints are hidden while an error is shown and restored (with the stale result cleared) when the key or provider is edited. Failure path exercised over the real network with an invalid `sk-proj-…` key (OpenAI 401, sanitized message, key not echoed, config untouched).
- [x] Short laptop windows: at 1366×650 / 1280×650 the sidebar chat item was clipped and Overview/Free quota/Settings overflowed by 18–32 px → `@media (max-height: 700px)` compaction + `#session-list { min-height: 34px }`; all 10 tabs fit at both sizes.
- [x] Advanced settings: provider-card picker bounded to `min(600px, 100dvh - 190px)` with internal scroll (open page height 1851 → 1385 px at 1366×768).
- [x] Chat error flow exercised live (failed send renders the inline provider error and context bar; layout stays 708/708).
- [x] New Node wiring test "provider model panel, summary chips and quick connect report state truthfully" (14/14 Node tests pass); docs and evidence updated; committed and pushed.

## Step 12 — Live provider checks: OpenRouter free NVIDIA model + local qwen3:1.7b (2026-12-31)

- [x] Ran `nvidia/nemotron-3.5-lightning:free` on OpenRouter through the real gateway `/ws` with a temporary free-tier key (passed only via `OPENROUTER_API_KEY`, never written to disk): `providers.list` shows the `openrouter` provider configured, `providers.models` returns 440 live models (4 free NVIDIA), three `agent.send` turns answered (intro, in-session name recall, English question).
- [x] Fixed Chat Completions reasoning streams: `delta.reasoning` (OpenRouter/NVIDIA style) is now emitted as `ThinkingDelta` → `agent.thinking` like `delta.reasoning_content`; test `openrouter_reasoning_deltas_are_surfaced_as_thinking`.
- [x] Fixed free-tier failover: a `:free`/`-free` primary model now only falls back to other free-tier models (`QuotaRouter::fallback_models`), so a zero-credit key no longer ends in a misleading paid-model `402 requires more credits`; test `free_tier_models_only_fail_over_to_free_tier_models`.
- [x] Verified `reasoning: {enabled: false}` via `request_options` gives an earlier first token (1.76 s vs 5.77 s) with no thinking phase.
- [x] Installed Ollama 0.40.26 to `E:\Ollama` (`OLLAMA_MODELS=E:\OllamaModels`), completed `ollama pull qwen3:1.7b` (1.4 GB), benchmarked direct chat (about 10.3-11.1 tokens/s on the 2-core i5-7200U, cold load 2.6 s, warm first token 0.8 s) and three gateway `/ws` turns (22-33 s per turn because the 1,550-token system prompt is processed at about 40 tokens/s).
- [x] Evidence: `verification/verification-live-providers-2026-12-31.json`; docs `docs/providers.md`, `docs/one-key-providers.md`, `STATUS.md`, `WORK.md` updated.

## Step 13 — Key save/status/run auto-repair and one-click plugin catalog (2026-12-31)

User report (with screenshots): adding an API key in the Web UI did not save or
show a truthful status, a key added from the CLI did not run, and plugins had to
be installed manually by path/Git URL with no complete ready-to-use pack.

- [x] Startup self-repair (`waseemos-gateway/src/repair.rs`, called from `runtime.rs` before `validate_config`): a key pasted into `agent.model` or `providers.<name>.api_key_env` is moved into the matching `providers.<target>.api_key` (provider detected from the key prefix), the env field is reset to a real environment variable name, a real replacement model is selected (cached catalog -> live model list -> local Ollama -> `openrouter/auto`), and the repaired file is persisted with a `.pre-repair.bak` copy. Only repaired fields are written back; keys never appear in logs or messages.
- [x] Validation (`waseemos-types/src/model.rs`, `waseemos-config/src/validation.rs`): `looks_like_api_key`/`is_env_var_name`; key-shaped `agent.model`, model aliases, router candidates/fallback and non-env `api_key_env` are rejected with explicit errors.
- [x] Generic `openai-compatible`/`bedrock` thinking levels are a no-op instead of an error (`thinking.rs`), so a default `agent.thinking: "high"` no longer fails every OpenRouter request.
- [x] Vault works without manual setup (`Vault::open_local`): `WASEEMOS_VAULT_PASSPHRASE` wins when set, otherwise a random owner-only `<data_dir>/vault.passphrase` is generated once; `quota.list` reports `vault_mode`.
- [x] Truthful key status (`providers.list`): config key, environment variable and vault key are all detected (with provider aliases such as `gemini`/`google`) and reported as `key_configured` plus `key_source` (`config` | `environment` | `vault` | `none`); key-shaped values are never offered as models.
- [x] Discovery works on real networks: 30 s model-list timeout; Web UI idle deadlines of 60 s for `providers.models`/`providers.autoconfigure`, 30 s for `quota.probe`, 200 s for Git plugin installs.
- [x] Free-tier-first ranking (`discovery.rs`): provider-listed `:free`/`-free` models outrank every paid model, including unknown families; failover (`quota/router.rs`) tries free-tier models first for a paid primary too, so a key without credits still runs.
- [x] Failover actually triggers (`factory.rs`): HTTP failures are matched by status code inside `API error (<code> <reason>): ...` (previously `api error (402)` never matched `402 Payment Required`), and an exhausted multi-model route reports `no model candidate could serve the request`.
- [x] Concurrent control RPC dispatch (`ws_handler.rs`, max 16 in flight per socket): a slow `providers.models` no longer blocks `gateway.status`, `plugins.list` or the UI connection handshake; regression `tests/concurrent_rpc.rs`.
- [x] One-click bundled plugins (`build.rs`, `plugins.rs`, `protocol.rs`, `control.rs`, Web UI): every `plugins/*` pack is embedded at build time; `plugins.catalog` lists packs with real skill names/counts and install state; `plugins.install_pack {name}` installs a pack atomically in one click; the Plugins page shows the catalog first (Install -> Enable -> Installed) and moves the local-path/Git forms under a collapsed **Advanced install** disclosure.
- [x] Complete pack content: the eight social workflow skills (Facebook, Instagram, LinkedIn, Mastodon, Pinterest, Reddit, Snapchat, Twitch) were 0.9-1.1 KB stubs and are now 3-4 KB runbooks with preflight, draft preparation, approval gate, live-UI execution, verification and failure handling; pack version 1.2.0 (21 skills).
- [x] Live proof on the real config of this machine: repaired `~/.waseemos/waseemos.json`, `providers.list` key sources, vault round-trip, 441 live OpenRouter models, failover 402 -> `liquid/lfm-3-1.7b:free` and reply `READY` in 5.7 s, second turn `4` in 1.4 s, Edge CDP one-click install with 0 console errors and 0 overflow. Evidence: `verification/verification-key-auto-repair-plugins-2026-12-31.json`.
- [x] Gates: fmt, clippy `-D warnings`, full workspace tests, `verify-docs.py`, `check-deps.py`, Python 18/18, Node 16/16, `git diff --check`.
