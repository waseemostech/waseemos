## Summary

<!-- What changed and why. Link the WORK.md item if applicable. -->

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
- [ ] `cargo test --workspace --all-targets --locked`
- [ ] `python scripts/verify-docs.py` and `python scripts/check-deps.py`
- [ ] Evidence recorded in `verification/` (if claiming a fix or new capability)

## Untested / risks

<!-- List anything not exercised locally and the steps needed to verify it. -->
