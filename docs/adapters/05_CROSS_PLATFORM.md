# 5. Cross-Platform Strategy

> **Status:** Platform strategy only. A target triple in this plan is not evidence of a supported WaseemOS target. Support requires a real host and target-specific CI evidence.

## 5.1 Shared protocol, target-specific artifacts

Use one manifest and protocol across platforms, but produce target-specific binaries where native execution is needed.

Examples of Rust target triples (verify toolchain support and actual device ABI):
- Windows x86_64: `x86_64-pc-windows-msvc`
- Windows ARM64: `aarch64-pc-windows-msvc`
- Linux x86_64: `x86_64-unknown-linux-gnu`
- Linux ARM64: `aarch64-unknown-linux-gnu`
- macOS Apple Silicon: `aarch64-apple-darwin`
- macOS Intel: `x86_64-apple-darwin`
- Android ARM64: `aarch64-linux-android`
- Android ARMv7: `armv7-linux-androideabi`

These targets may require platform-specific linkers, SDKs, NDKs, signing and packaging.

## 5.2 Recommended deployment

**Windows/Linux/macOS**
- Core may run a local restricted build worker.
- Native adapter child processes are possible with OS-specific sandboxing.
- WASM is preferred for portable third-party adapters.

**Android**
- Do not assume the desktop build pipeline is available inside the app.
- Prefer WASM runtime or Android-compatible native libraries/process model.
- Native adapter packaging must respect Android app sandbox and ABI.
- Heavy builds can be delegated to an explicitly trusted build worker, with artifact provenance returned.
- Any downloaded executable must pass signature, compatibility and policy checks.

## 5.3 Platform capability negotiation

Each adapter declares platform support. At activation:
- compare target triple/ABI;
- verify runtime host support;
- verify required system libraries;
- verify permissions;
- verify available credentials;
- verify sandbox support.

If unsupported, keep slot registered and show `unsupported_platform`; do not attempt unsafe execution.

## 5.4 Shared development experience

The Core Agent should see a consistent Build Worker API on all platforms. The implementation behind that API may differ:
- local Cargo worker;
- remote build worker;
- prebuilt signed artifact;
- WASM packaging.

The agent should not need to know platform-specific shell commands unless the skill explicitly needs them.
