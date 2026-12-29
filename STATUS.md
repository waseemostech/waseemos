# STATUS — WaseemOS (2026-12-30)

Authoritative engineering rules and full backlog: [WORK.md](WORK.md). Session evidence: [verification/verification-ci-fixes-2026-12-29.json](verification/verification-ci-fixes-2026-12-29.json).

## Current state

- **GitHub billing gate cleared.** Pushed `dd4ecbe` to `origin/main` (includes the 3 earlier commits `aebe08c`, `a115d4c`, `1a477b8`). Hosted jobs now start normally.
- **First hosted run on `dd4ecbe`:** `Rust quality` (`52600549764`) — Windows, Ubuntu, RustSec audit, static docs/scripts/deps audit all **passed**; macOS job was cancelled by GitHub before starting (0 steps, no logs); `Reproducible release build` hit its 45-minute job timeout during the first cold release build (was still compiling dependencies).
  - Fix: `ci.yml` reproducibility job `timeout-minutes: 120` plus `Swatinem/rust-cache` on the first independent target dir.
- **Container (`52600549729`) and Secret protection (`52600549787`) failed on real defects revealed once jobs started:**
  - `Dockerfile` / `.dockerignore`: Cargo.toml declares `[patch.crates-io] proc-macro-error2 = { path = "vendor/proc-macro-error2" }`, but `.dockerignore` excluded `vendor/` and Dockerfile never copied it (`patch location /build/vendor/proc-macro-error2 does not contain packages matching proc-macro-error2`). Fixed by whitelisting `vendor/` and adding `COPY vendor vendor` before the build.
  - `.gitleaks.toml`: two `generic-api-key` false positives on SHA-256 integrity hashes in evidence JSON files whose paths contain `secrets.rs`/`secrets.yml`. Extended the existing narrow exact-path/exact-pattern allowlist (default rules stay active elsewhere); verified with the exact `gitleaks v8.30.1` binary: 0 findings across all 24 commits.
- **Actions fixes landed in `dd4ecbe`:** all 13 action references pinned to verified full commit SHAs of Node 24 releases; static checks consolidated into one Ubuntu job + `scripts/check-deps.py`; Cargo build cache on 3-OS matrix; duplicate Gitleaks job removed; `verify-docs.py` enforces SHA pinning; `.cargo/config.toml` macOS `-Wl,-no_compact_unwind`; flaky channel-actor cancellation test fixed; 32+ unreferenced public functions/types and 2 orphan crate deps removed.
- **D:-drive toolchain installed (C: unused):** WSL2 distro `WaseemosTools` at `D:\wsl-tools\distro` with Rust 1.99.1 + `x86_64-unknown-linux-musl` + cargo registry cache + Debian bookworm `musl-gcc.specs` wrapper. Used to verify the exact Dockerfile static-musl compile of the final workspace source.

## Verified locally

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` (0 warnings) — exit 0
- `cargo test --workspace --all-targets --locked` — exit 0, **63 suites, 419 passed / 0 failed / 7 ignored**
- `cargo build --workspace --all-targets --locked` — exit 0, `target/debug/waseemos.exe` (140,838,400 B)
- `cargo build --release --locked --package waseemos-cli --bin waseemos` — exit 0, `target/release/waseemos.exe` (79,951,360 B, SHA-256 `0398b643c88875379c24ba5d4ae82436d86e6f21a361d9b9a595c96e3ee6e00b`), prints `waseemos 0.1.0`
- Static musl release build on D:-drive WSL (`WaseemosTools`, bookworm specs, exact Dockerfile flags) — exit 0, static EXEC with no `INTERP` / no dynamic section, 63,636,096 B, SHA-256 `cdea05a1e6fbf232be8f003165b529e9476aa3b887b4fe1a378a03fe9bf1f69c`, prints `waseemos 0.1.0`
- `gitleaks v8.30.1 git . --redact --log-opts=--all` — 0 findings across 24 commits
- `python scripts/verify-docs.py`, unittest (10), Node UI tests (5), `python scripts/check-deps.py`, `git diff --check` — all exit 0
- Cancelled-actor regression test: 40/40 repeated passes

## Unverified / next step

1. Push the follow-up fixes (`.dockerignore`, `Dockerfile`, `.gitleaks.toml`, `ci.yml`, docs) and confirm all hosted workflows pass on the new SHA.
2. Hosted checks still pending after the push: Docker image build + `container-smoke.sh` + Trivy, macOS runner job (GitHub cancelled it before start in the first run), and the two-build reproducibility hash comparison. Local Docker Desktop install was skipped because it requires Administrator privileges.
