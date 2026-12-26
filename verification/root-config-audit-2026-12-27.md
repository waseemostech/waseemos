# Root and configuration audit (2026-12-27)

## Scope

Reviewed the root-level manifests and policy files, all checked-in JSON
configurations, Compose and Docker build inputs, GitHub workflow definitions,
secret-generation scripts, documentation index files, and the professional
skill-pack tree. This is a configuration and repository-layout review; it is
not a complete attacker-driven trace of every application HTTP, WebSocket,
channel, and tool input.

## Input inventory and dispositions

| Surface | Input and flow | Disposition |
| --- | --- | --- |
| CLI config selection | `--config` / `--profile` selects a JSON config; `waseemos-config` deserializes `WaseemosConfig` and validates it (`crates/waseemos-cli/src/main.rs`, `crates/waseemos-config/src/schema.rs:13`, `validation.rs`). | Operator-controlled. Unknown fields are rejected across config structs. `configs/local-ollama.json`, `configs/local-apis.json`, and `configs/container.json` parse against the current schema. |
| Local provider configs | Model and provider `base_url` values flow from the selected config into provider construction. | The checked-in local examples point to loopback Ollama. They contain no credentials. The container example points to `host.docker.internal`, the host model endpoint. |
| Container auth | Compose passes `WASEEMOS_GATEWAY_TOKEN_FILE` to the CLI, which rejects simultaneous token and token-file inputs and reads the mounted secret (`compose.yaml:14-19`, `main.rs:244-250`). | Secret is supplied as a Compose file secret and is not embedded in the checked-in JSON. Non-loopback container binding requires token/password auth (`main.rs:380-386`). |
| Container exposure | `WASEEMOS_HTTP_PORT` controls the published host port; the Compose mapping binds it to `127.0.0.1` (`compose.yaml:11-12`). | Host exposure remains loopback by default. Container listener binds `0.0.0.0` behind authentication. |
| Docker build context | Docker receives Cargo files, Rust source, container config, and the license file through `.dockerignore` and `Dockerfile`. | `LICENSE` is explicitly allowed by `.dockerignore` and copied into the build stage, so inherited Cargo `license-file` metadata is available to package operations. Runtime remains non-root, read-only, and drops capabilities (`Dockerfile`, `compose.yaml`). |
| GitHub workflows | Push, pull request, and manual dispatch events select jobs through workflow path filters. Shell commands do not interpolate untrusted event fields. | Plugin skill changes now match `plugins/**`; root license changes match `LICENSE`. CI includes a test of the repository skill pack’s manifest, parsing, limits, duplicates, and dependency graph. Workflow permissions remain read-only. |
| Secret creation | POSIX and PowerShell scripts generate 32-byte random tokens with create-only behavior; repo ignore rules exclude `secrets/`. | No overwrite path was found; generated token content is not printed. |
| Gitleaks exceptions | Narrow allowlists cover a keyboard chord, a lockfile package name, and hashes in two named historical evidence files (`.gitleaks.toml`). | Exceptions are path- and pattern-bounded; other configs and workflow files remain scanned. |
| Personal contact metadata | Cargo author metadata and CLI help include the owner’s phone number. | Retained unchanged per the explicit owner decision recorded under W-P2-03 in `WORK.md`. |

## Issues fixed

1. `LICENSE` was MIT text with the literal copyright holder `owner`, while the
   owner had requested non-MIT owner-controlled terms. It now names Muhammad
   Waseem Akram (Waseem Jutt) and states all rights reserved. The workspace
   and all 16 crates inherit `license-file = "LICENSE"`; README agrees.
2. CI path filters omitted `plugins/**`, so skill-only edits could avoid the
   Rust quality workflow. The path is now included for push and pull request
   events, and the gateway unit suite validates the committed skill pack.
3. The Docker build context omitted `LICENSE`. `.dockerignore` and Dockerfile
   now include it for Cargo `license-file` metadata.
4. The container workflow's pull request path filter omitted `LICENSE`, so a
   license-only PR could skip the container/security workflow. Push and pull
   request filters now both include it.

## Checks

- `cargo check --workspace --locked`
- `cargo test -p waseemos-gateway --lib --locked` (47 passed, including the
  committed skill-pack regression)
- `python scripts/verify-docs.py`
- `python scripts/check-deps.py`
- `python -m unittest discover -s scripts/tests -v` (7 passed)
- `node --test scripts/tests/web_ui_test.mjs` (1 passed)
- `cargo fmt --all -- --check`
- `cargo metadata --no-deps --format-version 1` (16 packages expose inherited `license_file` metadata)
- `cargo package -p waseemos-gateway --list --allow-dirty --no-verify --locked`
  (package file list includes `LICENSE`)
- `git diff --check`

Docker is not installed on this host, so the image build, container smoke test,
and image scans were not run. The related container runtime evidence remains
open under W-P2-01 in `WORK.md`.
