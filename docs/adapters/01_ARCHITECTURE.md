# 1. Target Architecture

> **Status note (2026-12-28):** this document describes the target, not the current implementation. Repository evidence is in 00_REPOSITORY_AUDIT_AND_START_PLAN.md. The existing channel, provider, tool and skill systems have distinct contracts; integrate through typed bridges and do not report proposed lifecycle, signing or WASM features as implemented.

## 1.1 Mental model

- **Core Brain:** stable gateway, agent runtime, sessions, memory, policies, tool orchestration and authority.
- **Adapter Manager:** owns discovery, validation, lifecycle, health, activation and rollback.
- **Adapter slots:** known identities/paths registered at startup. Slots can be empty, disabled, awaiting credentials, installed, or active.
- **Skills:** dynamically loadable instruction/workflow packages used by the agent. Skills may be created and hot-reloaded without rebuilding Core.
- **Build Worker:** proposed restricted capability for Rust tooling, tests and packaging. The current Docker sandbox is not this worker.
- **Trust Authority:** computes package fingerprints, verifies signatures and issues scoped runtime grants.
- **Sandbox/Process Host:** runs adapters outside the Core process where possible.

## 1.2 Logical architecture

```mermaid
flowchart TB
  U[User / API / TUI / Web UI] --> G[Gateway]
  G --> A[Core Agent Runtime]
  A <--> S[Skill Registry - Hot Reload]
  A <--> D[Capability Discovery]
  A --> AM[Adapter Manager]
  AM --> R[Live Adapter Registry]
  AM --> V[Manifest and Compatibility Validator]
  AM --> T[Test and Security Pipeline]
  AM --> B[Restricted Rust Build Worker]
  T --> H[SHA-256 Fingerprint]
  H --> SIG[Core Ed25519 Signing Authority]
  SIG --> P[Permission Grant]
  P --> R
  R --> X[Sandbox / Child Process / WASM Host]
  X --> AD[Active Adapters]
  AD --> MON[Health Monitor / Event Bus]
  MON --> AM
  AM --> DB[(Persistent Adapter State)]
```

## 1.3 Startup behavior

On gateway startup:

1. Load Core configuration and persistent adapter metadata.
2. Initialize the Adapter Manager and its live registry.
3. Register the 20 Spark base slots plus the three WaseemOS-specific channel slots and their known workspace paths (23 proposed identities total).
4. Validate manifests and installed artifacts without executing untrusted code.
5. Restore only adapters explicitly configured to auto-start and whose credentials, permissions and compatibility checks pass.
6. Mark unavailable adapters with a real state such as `needs_credentials`, `missing_artifact`, `unsupported_platform`, or `disabled`.
7. Load skill registry and discover skill files.
8. Start health monitoring and event routing.
9. Continue gateway startup even if an optional adapter fails; isolate the failure and report it.

**Important:** "23 slots registered" means the Core knows the slot identities and paths. It does not mean any integration is authenticated, connected, or operational.

## 1.4 Runtime adapter development flow

```mermaid
sequenceDiagram
  participant User
  participant Agent as Core Agent
  participant Skills as Skill Registry
  participant Build as Rust Build Worker
  participant Lab as Isolated Test Lab
  participant Trust as Trust Authority
  participant Manager as Adapter Manager
  participant Registry as Live Registry

  User->>Agent: Add adapter X
  Agent->>Skills: Check required workflow skill
  alt Skill missing
    Agent->>Skills: Generate, validate and register skill
  end
  Agent->>Build: Create isolated adapter project
  Build->>Lab: Compile and run tests
  Lab-->>Build: Test results and diagnostics
  Build-->>Agent: Artifact + build metadata
  Agent->>Trust: Request fingerprint and approval
  Trust->>Trust: SHA-256 + policy + Ed25519 signature
  Trust-->>Manager: Signed package and scoped permissions
  Manager->>Registry: Atomic activation/swap
  Registry-->>Agent: Active adapter status
  Agent-->>User: Verified result and adapter identity
```

## 1.5 Runtime no-restart guarantee

The following operations must be runtime operations, not gateway-startup-only wiring:

- install/register adapter
- validate adapter
- start adapter
- stop adapter
- detach/unload adapter
- upgrade/swap adapter
- rollback to prior version
- enable/disable adapter
- refresh/reload skill
- inspect status and logs

A hot-plug operation must not restart the gateway, unrelated adapters, current agent runs, sessions or cron scheduler.

Some platform-level dependencies may require a one-time installation or a separate worker restart. Report those requirements explicitly; do not silently restart the whole OS.

## 1.6 Atomic activation

Build and validate a new adapter version in a staging directory. Keep the current version active. Only after all checks pass:

1. create immutable version directory;
2. verify artifact fingerprint and signature;
3. acquire that adapter's lifecycle lock;
4. prepare new runtime instance;
5. health-check it;
6. atomically replace registry handle;
7. drain old in-flight calls;
8. stop old instance;
9. persist active version.

If any step fails, close the staged instance and keep the old version active.

## 1.7 Avoid global locks

Never hold a global adapter-map lock while awaiting network I/O, process startup, adapter stop, health checks or outbound sends.

Use:
- short-lived registry read/write lock for map access;
- one per-adapter owner task with a bounded lifecycle mailbox;
- per-adapter state machine;
- bounded operation timeouts;
- cancellation tokens;
- explicit draining state;
- idempotent start/stop.
