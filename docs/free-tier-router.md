# Free-tier quota router (`W-P2-10`)

WaseemOS can route `agent.model: "auto"` across providers you already hold
legitimate free-tier keys for. It never creates accounts, scrapes provider
sites, or harvests credentials: you paste your own keys once, they are
encrypted at rest, quota is read from official endpoints, and routing fails
over to the healthiest usable route or a local model.

## Components

| Piece | Location | Purpose |
| --- | --- | --- |
| Encrypted vault | `crates/waseemos-providers/src/quota/vault.rs` | AES-256-GCM with PBKDF2-HMAC-SHA256 (100,000 iterations), random 16-byte salt and 12-byte nonce, atomic owner-only file `~/.waseemos/free-tier-vault.json`; passphrase from `WASEEMOS_VAULT_PASSPHRASE` or an auto-generated owner-only `<data_dir>/vault.passphrase` |
| Quota probes | `crates/waseemos-providers/src/quota/probe.rs` | Bounded 8 s GETs against documented endpoints; error text is secret-scrubbed and truncated |
| Router | `crates/waseemos-providers/src/quota/router.rs` | Health/cooldown tracking, candidate ranking, local fallback, runtime outcome recording |
| Config | `router` section in `waseemos.json` | `enabled`, `candidates`, `fallback`, `probe_ttl_secs` |
| Gateway RPC | `quota.list`, `quota.set`, `quota.remove`, `quota.probe` | Authenticated control methods; key values are never returned |
| Web UI | **Free quota** tab (`features/quota.js`) | Live status table, encrypted key form, probe button, current auto route |

## Setting up

1. Optionally set your own passphrase on the gateway process (never written to
   disk): `WASEEMOS_VAULT_PASSPHRASE=<long random passphrase>`. Without it, the
   first key save generates a random 256-bit passphrase once and keeps it in
   `<data_dir>/vault.passphrase` with owner-only permissions (0600 on Unix), so
   the Free quota form works out of the box.
2. Create your own free-tier keys at the provider consoles listed in the UI
   (OpenRouter, GroqCloud, Google AI Studio, Cerebras).
3. Add each key in the **Free quota** tab (or `quota.set {provider, api_key}`).
   Only a short HMAC fingerprint (`key_id`) is shown back.
4. Click **Probe now** (`quota.probe`) to read live quota/health.

The vault file is always encrypted; no key is ever written in plaintext.
`WASEEMOS_VAULT_PASSPHRASE` takes precedence over the local passphrase file.
If you add an environment passphrase after a local-passphrase vault already
exists, decryption fails loudly ("wrong passphrase or corrupted vault") instead
of silently creating a new empty vault; keep using the same passphrase source.
`quota.list` reports `vault_mode` (`env_passphrase` or `local_passphrase_file`).

## Probe endpoints

| Provider | Endpoint | Quota source |
| --- | --- | --- |
| OpenRouter | `GET https://openrouter.ai/api/v1/key` | JSON `data.limit`, `data.usage`, `data.is_free_tier` → remaining = limit − usage |
| GroqCloud | `GET https://api.groq.com/openai/v1/models` | `x-ratelimit-remaining-requests`, `x-ratelimit-limit-requests`, `x-ratelimit-remaining-tokens`, `x-ratelimit-limit-tokens`, reset headers |
| Google AI Studio | `GET https://generativelanguage.googleapis.com/v1beta/models` (`x-goog-api-key`) | Key validity, latency and any `x-ratelimit-*` headers the API returns; fields stay empty when not exposed |
| Cerebras | `GET https://api.cerebras.ai/v1/models` | Key validity, latency and any `x-ratelimit-*` headers |
| Local Ollama | `GET http://127.0.0.1:11434/api/tags` (or `OLLAMA_HOST`) | Local availability; used as fallback |

A custom candidate provider with `providers.<name>.base_url` is probed at
`<base_url>/models` with `Authorization: Bearer`.

No quota value is fabricated: when a provider does not expose remaining quota
on its probe endpoint, the snapshot leaves those fields `null` and reports only
status and latency.

## Auto routing

```json
{
  "agent": { "model": "auto" },
  "router": {
    "enabled": true,
    "candidates": [
      "openrouter/openai/gpt-oss-120b:free",
      "groq/openai/gpt-oss-120b"
    ],
    "fallback": "ollama/qwen3.5:4b",
    "probe_ttl_secs": 60
  }
}
```

Selection order:

1. Skip candidates whose provider is in an active cooldown or whose latest
   snapshot is `rate_limited` or `invalid_credentials`.
2. Prefer higher remaining-request ratio, then lower probe latency.
3. If every remote candidate is unusable, use `router.fallback` (local Ollama).
4. Record real outcomes after each run: HTTP 429 sets a bounded cooldown
   (default 60 s, `retry-after` honoured, max 900 s), 401/403 marks
   `invalid_credentials`, success clears cooldown and marks `healthy`.

Keys resolved from the vault are injected only into the in-memory provider
config for that run; the saved `waseemos.json` is never rewritten with them.

## Verification

- Unit tests: `crates/waseemos-providers/src/quota/vault.rs` (encryption round
  trip, wrong-passphrase rejection, provider validation, local passphrase file
  creation and reuse without manual setup) and `probe.rs` (reset
  duration parsing, secret scrubbing).
- Integration tests: `crates/waseemos-providers/tests/quota_router.rs`
  (labelled MOCK local HTTP fixtures for OpenRouter/Groq quota fields, 401
  scrubbing, 429 cooldown → fallback → recovery, vault encryption) and
  `crates/waseemos-gateway/tests/quota_rpc.rs` (real `/ws` RPC against a real
  gateway and on-disk vault).
- Web UI: `scripts/tests/ui_control_wiring_test.mjs` checks RPC literals against
  `protocol.rs`; `scripts/tests/web_ui_test.mjs` checks asset wiring.
