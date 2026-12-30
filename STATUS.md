# STATUS — WaseemOS (2026-12-30)

Authoritative engineering rules and full backlog: [WORK.md](WORK.md). Session evidence: [verification/verification-ci-fixes-2026-12-29.json](verification/verification-ci-fixes-2026-12-29.json).

## Hosted CI state (`origin/main`)

- **Container and security — PASS** (`52641281755`, `3240c6c`; image build, `container-smoke.sh`, Trivy 0 HIGH/CRITICAL).
- **Secret protection — PASS** (Gitleaks 0 findings on every push).
- **Rust quality — PASS except macOS** (`52645819469`, `46ceffd`): Windows ✅, Ubuntu ✅, RustSec audit ✅, static docs/scripts/deps audit ✅, **Reproducible release build ✅** — both independent cold builds produced `565f6d366a1239908273d09929cfc4506d5fa2ad931a4c2755289ab8571607c9`.
- **macOS job:** GitHub never assigns a runner; the job is cancelled exactly 15 minutes after queueing (`runner_name` empty) in every run since 2026-12-29. Hosted account/runner provisioning issue, not a code or workflow failure; macOS last ran successfully on 2026-12-26.

## Root causes fixed this session

1. Static-musl `PT_INTERP`/`NEEDED` link failure — `-C relocation-model=static` + stronger `readelf` gate.
2. Docker build missing `vendor/proc-macro-error2` patch context — `.dockerignore` whitelist + `COPY vendor vendor`.
3. Gitleaks false positives on evidence SHA-256 maps — narrow exact-path allowlist.
4. Invalid `${{ runner.temp }}` in job-level `env` — removed; `actionlint` clean.
5. Reproducibility job timeout 45 → 120 min, `CARGO_BUILD_JOBS=4`.
6. Release nondeterminism — `cranelift-codegen` ISLE paths embedded absolute target dirs; `--remap-path-prefix` rules ordered last-match-wins; `scripts/repro-diff.py` prints byte-level evidence on mismatch.
7. Auto-cancellation of active runs — stale re-queued run for an old SHA entered the branch-wide concurrency group; all groups now scoped to `github.sha`.
8. `SOURCE_DATE_EPOCH` bounded to RFC 3339 so `BuildInfo::from_env` cannot panic.
9. Earlier: Node 24 SHA-pinned actions, macOS linker warning, flaky channel-actor test, 32+ unreferenced public items and 2 orphan dependencies removed.

## Verified locally

- fmt/check/clippy (`-D warnings`, 0 warnings), `cargo test --workspace --all-targets --locked` (63 suites, 419 passed / 0 failed / 7 ignored), debug and release Windows binaries (`target/release/waseemos.exe` prints `waseemos 0.1.0`).
- Static musl release build on D:-drive WSL (`WaseemosTools`): static EXEC, no `INTERP`, no dynamic section, `waseemos 0.1.0`.
- `gitleaks v8.30.1` 0 findings, `actionlint v1.7.12` clean, `verify-docs.py`, 10 Python + 5 Node UI tests, `check-deps.py`, `git diff --check`.
- Local disk is nearly full (D: 0.16 GB, C: 6 GB); heavy builds run on GitHub Actions instead.

## Open items

- W-P2-06 live external acceptance matrix (requires real provider/channel credentials).
- macOS hosted runner availability (GitHub account side).
