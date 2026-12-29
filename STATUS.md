# STATUS — WaseemOS (2026-12-30)

Authoritative engineering rules and full backlog: [WORK.md](WORK.md). Session evidence: [verification/verification-ci-fixes-2026-12-29.json](verification/verification-ci-fixes-2026-12-29.json).

## Current state

- **GitHub billing gate cleared; all fixes pushed to `origin/main`** (`dd4ecbe`, `1a03daa`, `afc37ef`, `a1ec5b0`, `3d2c3e7`, `30ad549` + reproducibility fix in this commit).
- **Container and security — PASS** (`52610713770`, `1a03daa`): static-musl image built with `readelf` gates, `container-smoke.sh` passed (`PASS: health, assets, request IDs, auth rejection/acceptance and graceful shutdown`), Trivy HIGH/CRITICAL scan clean (0 vulnerabilities on debian 13.8), image `sha256:37fa9a854d7d3d343cd358f0325cb0da91b364159fcadcb9041811c1731da7d0`.
- **Secret protection — PASS** (`52609000754`, `52611093481`, `52611461745`, `52616311366`, `52632847851`): Gitleaks 0 findings across all commits.
- **Reproducibility root cause found and fixed:** hosted run `52616311298` produced `9ee84fa3…` vs `b521f193…`. `strings` on the locally built release ELF proved `cranelift-codegen` generated ISLE files embed absolute `$CARGO_TARGET_DIR` paths in `panic::Location` metadata (5 `/root/repro-a/release/build/.../out/*.rs` strings). CI now passes identical `RUSTFLAGS` with `--remap-path-prefix` for both target dirs and workspace root, plus `CARGO_BUILD_JOBS=4`; mechanism proven with a minimal `Location::caller()` test on Rust 1.99.1. `crates/waseemos-types/build.rs` now bounds `SOURCE_DATE_EPOCH` to RFC 3339 so `BuildInfo::from_env` cannot panic at runtime.
- **Root causes fixed across the session:** static-musl `PT_INTERP`/`NEEDED` link failure (`-C relocation-model=static`), missing `vendor/` Docker patch context, Gitleaks false positives on evidence SHA-256 maps, invalid `runner.temp` in job-level `env`, reproducibility job 45-minute timeout raised to 120, Node 24 full-SHA action pins, macOS compact-unwind linker warning, flaky channel-actor cancellation test, 32+ unreferenced public functions/types and 2 orphan crate deps.
- **D:-drive toolchain installed (C: unused):** WSL2 distro `WaseemosTools` at `D:\wsl-tools\distro` with Rust 1.99.1 + `x86_64-unknown-linux-musl` + cargo registry cache + Debian bookworm `musl-gcc.specs`; `gitleaks v8.30.1` and `actionlint v1.7.12` in `D:\wsl-tools\bin`.

## Verified locally

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` (0 warnings) — exit 0
- `cargo test --workspace --all-targets --locked` — exit 0, **63 suites, 419 passed / 0 failed / 7 ignored**
- `cargo build --workspace --all-targets --locked` — exit 0, `target/debug/waseemos.exe` (140,838,400 B)
- `cargo build --release --locked --package waseemos-cli --bin waseemos` — exit 0, `target/release/waseemos.exe` (79,951,360 B, SHA-256 `0398b643c88875379c24ba5d4ae82436d86e6f21a361d9b9a595c96e3ee6e00b`), prints `waseemos 0.1.0`
- Static musl release build on D:-drive WSL (`WaseemosTools`, bookworm specs, exact Dockerfile flags) — exit 0, static EXEC with no `INTERP` / no dynamic section, 63,636,096 B, SHA-256 `cdea05a1e6fbf232be8f003165b529e9476aa3b887b4fe1a378a03fe9bf1f69c`, prints `waseemos 0.1.0`
- `gitleaks v8.30.1 git . --redact --log-opts=--all` — 0 findings; `actionlint v1.7.12 .github/workflows/*.yml` — exit 0
- `python scripts/verify-docs.py`, unittest (10), Node UI tests (5), `python scripts/check-deps.py`, `git diff --check` — all exit 0
- Cancelled-actor regression test: 40/40 repeated passes

## Remaining open issues

1. Hosted `Reproducible release build` with `--remap-path-prefix` and `CARGO_BUILD_JOBS=4` needs to complete with matching SHA-256 hashes.
2. macOS runner job remains cancelled by GitHub before start (0 steps, no logs); retry when macOS hosted runner capacity/billing is available.
