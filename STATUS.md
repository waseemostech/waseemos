# STATUS — WaseemOS (2026-12-30)

Authoritative engineering rules and full backlog: [WORK.md](WORK.md). Session evidence: [verification/verification-refactor-audit-2026-12-30.json](verification/verification-refactor-audit-2026-12-30.json), [verification/verification-ci-fixes-2026-12-29.json](verification/verification-ci-fixes-2026-12-29.json).

## Hosted CI state (`origin/main`)

- **Container and security — PASS** (`52641281755`, `3240c6c`; image build, `container-smoke.sh`, Trivy 0 HIGH/CRITICAL).
- **Secret protection — PASS** (Gitleaks 0 findings on every push).
- **Rust quality — PASS except macOS** (`52645819469`, `46ceffd`): Windows ✅, Ubuntu ✅, RustSec audit ✅, static docs/scripts/deps audit ✅, **Reproducible release build ✅** — both independent cold builds produced `565f6d366a1239908273d09929cfc4506d5fa2ad931a4c2755289ab8571607c9`.
- **macOS job:** GitHub never assigns a runner; the job is cancelled exactly 15 minutes after queueing (`runner_name` empty) in every run since 2026-12-29. Hosted account/runner provisioning issue, not a code or workflow failure; macOS last ran successfully on 2026-12-26.

## Root causes fixed this session (W-P2-08)

1. **Stale cross-worktree local build artifacts:** the local `target/` contained rlibs/exes built from a different WorkBuddy worktree (`waseemos-mcp`, `waseemos-swarm`, different `waseemos-config` schema), silently reused by Cargo due to older source mtimes. `cargo clean` + clean rebuild from this workspace's source restored trustworthy local verification.
2. **Shutdown run-admission race:** a turn queued behind the per-session run gate could start after `gateway.stop` began. `GatewayState::run_message_with_images` now checks `is_shutting_down()` immediately after acquiring the gate; new `crates/waseemos-gateway/tests/shutdown_race.rs` proves the queued run never reaches the provider.
3. **Dead code removed:** unreachable Tailscale auth branch + `allow_tailscale` parameter in `auth.rs`, test-only `waseemos-utils` modules (`dedup`, `format`, `json`, `retry`) and their unused `tokio`/`tracing` dependencies, and `ModelId::is_anthropic`/`is_openai`.
4. **Shared helpers consolidated:** `ChannelsConfig::is_enabled`/`set_enabled`, `SECRET_FIELD_NAMES`/`redact_secret_fields`, `runtime::collect_text`, `AgentRunner::build_prompt`, `secrets::bound_body`.
5. **Flaky Windows coding test:** `coding_tools` now compiles each exec run to a unique executable name (avoids exe-handle races) and prints tool output on assertion failure.

## Verified locally (final tree, 2026-12-30)

- `cargo fmt --all -- --check` ✅, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` ✅ (0 warnings), `cargo test --workspace --all-targets --locked` ✅ (**64 suites, 411 passed / 0 failed / 7 ignored**, 0 compiler warnings).
- `python scripts/verify-docs.py` ✅ (31 documents, 106 relative links, 49 live WS methods, 1 OPEN backlog item, 13 pinned actions, 35 evidence JSONs), `python scripts/check-deps.py` ✅ (18 crates, 0 unused deps), `python -m unittest discover -s scripts/tests` ✅ (10/10), `node --test scripts/tests/web_ui_test.mjs scripts/tests/ui_control_wiring_test.mjs` ✅ (5/5), `git diff --check` ✅.
- Earlier Edge CDP browser acceptance remains valid and is recorded in `verification/verification-hardening-edge-2026-12-29.json`.

## Open items

- W-P2-06 live external acceptance matrix (requires real provider/channel credentials, Docker/Ollama services, unlocked interactive desktop).
- macOS hosted runner availability (GitHub account side).
