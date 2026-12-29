# Phase 5: Package store and restricted WASI host

## Delivered

`waseemos-adapters::package_store::PackageStore` stores approved package bytes under:

```text
<WASEEMOS_HOME>/adapters/packages/<adapter-id>/<semver>/<sha256>/
```

The CLI exposes:

```text
waseemos adapters packages install --package <package-directory> --approval <signed-approval.json>
waseemos adapters packages list
waseemos adapters packages run <adapter-id> <version> --permission <permission> --input-json <json>
```

The authenticated Gateway exposes `adapters.packages.run` with `{adapter_id, version, permission, input}`. It uses a four-call admission limit and does not report connection-active state.

Installation strictly reloads `adapter.json` and all package files, rejects symlinks and special files, stages bytes inside the target version directory, verifies the staged digest, and persists the approval/grants through the trust store before atomically publishing the digest directory. Reinstalling identical bytes verifies the existing content before returning success. Listing checks the content digest and adapter identity and reports `integrity_ok: false` for changed bytes. Crate coverage verifies storage and tamper rejection; a real-binary CLI integration test runs trust-key registration, signed install, list, and tamper reporting end to end.

`waseemos-adapters::wasm_host::WasmHost` runs a fresh WASI Preview 1 command instance through Wasmtime for each call. It re-loads the package, checks the exact target and current signed permission grant, and only then loads the exact entrypoint. Requests are bounded JSON on stdin; responses are bounded JSON on stdout. Each invocation has a 10,000,000 fuel default, 64 MiB linear-memory cap, 16 MiB module cap, 1 MiB request and response caps, one memory, 16 tables, and a 10,000-element table cap. The WASI context inherits no host environment, arguments, filesystem mounts, stdin/stdout, or stderr. Preview 1 does not provide network imports; the host explicitly rejects network imports, `poll_oneoff`, and non-WASI imports. Compiled modules are cached by package digest with an eight-module cap, while trust is rechecked on every call.

The pinned Rust toolchain now includes the `wasm32-wasip1` target. Rust adapter authors can build a command module with `cargo build --target wasm32-wasip1 --release`; other WASI language toolchains must target the same ABI.

## Security and lifecycle boundary

- A package install requires a previously trusted Ed25519 key and a valid, unexpired signed approval for the exact digest and permissions.
- Approvals are checked against the current policy revision and the trust store serializes policy changes with install authorization.
- The CLI and authenticated Gateway can execute a one-shot, approved WASI command. This is not Gateway activation or a live integration lifecycle. Slot binding, persistent connection state, automatic update, and rollback remain absent.
- The storage root is scoped to the current WaseemOS home. Operating-system ACL/permission hardening, quota/retention, uninstall, and hostile same-user isolation remain open.
- Permission is revalidated for every one-shot invocation. Platform/API compatibility beyond the `wasm32-wasip1` target, host API compatibility, concurrent lifecycle, and OS process-level isolation remain open.

## Verification

See `../../verification/verification-p5-wasi-host-2026-12-29.json` for the current runtime, CLI, Gateway and protocol checks; Phase 4 trust evidence remains in `../../verification/verification-p4-trust-primitives-2026-12-28.json`. WASM tests cover permitted JSON output, fuel exhaustion, denied permissions, and rejected network/poll imports. The package store and restricted one-shot host are implemented; persistent Gateway lifecycle and service-capability APIs remain open.
