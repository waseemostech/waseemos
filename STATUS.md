# STATUS — WaseemOS (2026-12-31)

Authoritative engineering rules and full backlog: [WORK.md](WORK.md). Session evidence: [verification/verification-live-subgates-2026-12-31.json](verification/verification-live-subgates-2026-12-31.json), [verification/verification-ui-connectivity-2026-12-31.json](verification/verification-ui-connectivity-2026-12-31.json), [verification/verification-refactor-audit-2026-12-30.json](verification/verification-refactor-audit-2026-12-30.json), [verification/verification-ci-fixes-2026-12-29.json](verification/verification-ci-fixes-2026-12-29.json).

## Hosted CI state (`origin/main`)

- **Container and security — PASS** (`52641281755`, `3240c6c`; image build, `container-smoke.sh`, Trivy 0 HIGH/CRITICAL).
- **Secret protection — PASS** (Gitleaks 0 findings on every push).
- **CI error bot — ACTIVE** (`.github/workflows/error-bot.yml`): watches failed/cancelled/timed-out runs, `/check-errors` comments and a 6-hour health schedule; reads real Actions job logs, deduplicates error signatures and updates one report. Also invoked by `workflow_dispatch`.
- **Rust quality — PASS except macOS** (`52645819469`, `46ceffd`): Windows ✅, Ubuntu ✅, RustSec audit ✅, static docs/scripts/deps audit ✅, **Reproducible release build ✅** — both independent cold builds produced `565f6d366a1239908273d09929cfc4506d5fa2ad931a4c2755289ab8571607c9`.
- **macOS job:** GitHub never assigns a runner; the job is cancelled exactly 15 minutes after queueing (`runner_name` empty) in every run since 2026-12-29. Hosted account/runner provisioning issue, not a code or workflow failure; macOS last ran successfully on 2026-12-26.

## Fixes in W-P2-08 / W-P2-09

1. **Stale cross-worktree local build artifacts:** `target/` contained rlibs/exes from a different worktree; `cargo clean` + rebuild from this workspace restored trustworthy verification.
2. **Shutdown run-admission race:** `run_message_with_images` re-checks `is_shutting_down()` after acquiring the session gate; `tests/shutdown_race.rs` proves queued runs never reach the provider.
3. **Dead code removed:** unreachable Tailscale auth branch and test-only `waseemos-utils` modules (`dedup`, `format`, `json`, `retry`) + unused `tokio`/`tracing` deps + `ModelId::is_anthropic`/`is_openai`.
4. **Shared helpers consolidated:** `ChannelsConfig::is_enabled`/`set_enabled`, `SECRET_FIELD_NAMES`/`redact_secret_fields`, `runtime::collect_text`, `AgentRunner::build_prompt`, `secrets::bound_body`.
5. **Web UI connectivity (W-P2-09):** bounded exponential-backoff auto-reconnect with jitter (max 8 attempts, 15 s cap), idempotent `disconnect()`, handshake-failure socket cleanup, hidden-tab polling pause and immediate refresh on `visibilitychange`, `hashchange` tab sync and dynamic document title.
6. **Web UI settings and layout (W-P2-09):** agent numeric validation + idle-deadline refresh after save, canvas link hidden state, pinned `.sidebar-bottom` with independently scrollable session history; 4 new Node connectivity/validation tests.
7. **Independent GitHub CI error-check bot:** `scripts/github_error_bot.py`, `.github/workflows/error-bot.yml`, `docs/error-bot.md`, 8 Python unit tests with labelled `MOCK` HTTP fixtures; live API dry-run verified.
8. **Real local external-acceptance gates (W-P2-06 sub-gates):** Edge 159 on Windows rejects `--remote-debugging-port=0` and never prints the DevTools ws URL to stderr; `crates/waseemos-browser/src/lib.rs` now launches on an explicit free loopback CDP port and connects through `/json/version`. Fixed a `.session-history`/`.sidebar-bottom` clipping regression at 800×600 found by the real UI acceptance probe and added bounded DOM diagnostics to `wait_for`.

## Verified locally (final tree, 2026-12-31)

- `cargo fmt --all -- --check` ✅, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` ✅ (0 warnings), `cargo test --workspace --all-targets --locked` ✅ (**64 suites, 411 passed / 0 failed / 7 ignored**, 0 warnings).
- `python scripts/verify-docs.py` ✅ (32 documents, 112 relative links, 49 live WS methods, 1 OPEN backlog item, 15 pinned actions, 36 evidence JSONs), `python scripts/check-deps.py` ✅ (18 crates, 0 unused deps), `python -m unittest discover -s scripts/tests` ✅ (18/18), `node --test scripts/tests/web_ui_test.mjs scripts/tests/ui_control_wiring_test.mjs scripts/tests/ui_connectivity_test.mjs` ✅ (9/9), `git diff --check` ✅.
- Browser visual check of Settings/Overview tabs, sidebar drawer and responsive layout passed; no horizontal overflow. Earlier Edge CDP acceptance remains valid and is recorded in `verification/verification-hardening-edge-2026-12-29.json`.
- Real local external-acceptance sub-gates passed: `host_browser`, `waseemos-browser` live Chromium, unlocked Win32 owned-window desktop, full self-contained `ui_acceptance` with real Edge, and `cargo audit` (0 vulnerabilities, 2 allowed unmaintained warnings). Evidence: `verification/verification-live-subgates-2026-12-31.json`.

## Open items

- W-P2-06 remaining external acceptance matrix: live Ollama tool-call test, live hosted providers (text/tool/vision/thinking), live messaging channels, Docker Compose/container-smoke/Trivy/Gitleaks, live transcription, and hosted runner availability. These require real credentials, services, phones or macOS hosts not present on this machine; no row is claimed passed without recorded evidence.
