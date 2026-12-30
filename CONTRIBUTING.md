# Contributing

WaseemOS is a single-workspace Rust project. Contributions are reviewed against the same gates as hosted CI; proof of execution is required, not intent.

## Before making changes

Read [STATUS.md](STATUS.md) for current verification state and [WORK.md](WORK.md) for the charter, evidence standard and backlog.

## Local verification gates

Run from the repository root:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-targets --locked
python scripts/verify-docs.py
python scripts/check-deps.py
python -m unittest discover -s scripts/tests
node --test scripts/tests/web_ui_test.mjs scripts/tests/ui_control_wiring_test.mjs
```

`cargo test --workspace --all-targets --locked` is the baseline proof. If `target/` was ever built from a different worktree or checkout, run `cargo clean` first so stale artifacts cannot be reused.

## Rules

- **No stubs, mocks presented as real behaviour, demo data or hardcoded outputs.** If a component uses a fixture or mock in a test, label it clearly.
- **Protocol and doc consistency:** live WebSocket methods, config defaults, channel adapter lists and file/asset counts are checked against source by `scripts/verify-docs.py`. Update docs when source changes.
- **Evidence:** record real command output and verification results in `verification/` when claiming a new capability or fix; link the record from `WORK.md`.
- **Commit messages:** use conventional prefixes (`fix:`, `feat:`, `refactor:`, `test:`, `docs:`, `ci:`) with a concise imperative subject.
- Keep changes focused and review `git diff --check` before submitting.

## Pull requests

- One logical change per PR.
- State what was run, what passed, and what remains untested (with exact steps to verify).
- Do not disable or weaken existing checks to make a run pass.
