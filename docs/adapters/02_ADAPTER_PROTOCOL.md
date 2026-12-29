# 2. Adapter Protocol and Lifecycle

> **Status:** Target protocol only. No universal adapter manifest/manager is present in this workspace. Map each host to its existing typed contract before implementation.

## 2.1 Adapter manifest

Use a versioned manifest. Example shape (adapt field names to repository conventions):

```toml
manifest_version = 1
id = "example.calendar"
name = "Example Calendar"
version = "0.1.0"
adapter_api = "1"
kind = "remote" # wasm | native_process | remote | built_in
entrypoint = "adapter.wasm"
platforms = ["windows-x86_64", "linux-x86_64", "android-aarch64"]
capabilities = ["calendar.read", "calendar.event.create"]
permissions = ["network:https://api.example.invalid"]
required_config = ["client_id"]
healthcheck = "health"
auto_start = false
```

Manifest validation:
- stable reverse-domain or similarly collision-resistant ID;
- semantic version;
- supported adapter API version;
- declared target platforms;
- bounded resource requirements;
- explicit capabilities and permissions;
- required configuration names (never store secrets in manifest);
- artifact type and entrypoint;
- dependency declarations and minimum Core version;
- no path traversal or symlink escape from adapter workspace.

## 2.2 Common lifecycle

States:

`DISCOVERED -> VALIDATING -> VALIDATED -> PREPARING -> STARTING -> ACTIVE -> DRAINING -> STOPPED`

Failure states:
- `INVALID_MANIFEST`
- `INCOMPATIBLE`
- `MISSING_DEPENDENCY`
- `NEEDS_CREDENTIALS`
- `BUILD_FAILED`
- `TEST_FAILED`
- `SIGNATURE_INVALID`
- `PERMISSION_DENIED`
- `START_FAILED`
- `UNHEALTHY`

All transitions must be explicit, persisted where appropriate, and visible through status APIs.

## 2.3 Proposed Rust abstraction

This is a conceptual interface, not a demand to force every adapter into one in-process trait. Use a host abstraction so WASM, child-process and remote adapters can share the same lifecycle.

```rust
pub trait AdapterHost: Send + Sync {
    async fn prepare(&self, package: VerifiedPackage) -> Result<PreparedAdapter>;
    async fn start(&self, adapter: PreparedAdapter, ctx: AdapterContext)
        -> Result<RunningAdapter>;
    async fn health(&self, adapter_id: &AdapterId) -> Result<HealthStatus>;
    async fn drain(&self, adapter_id: &AdapterId, timeout: Duration) -> Result<()>;
    async fn stop(&self, adapter_id: &AdapterId) -> Result<()>;
}
```

The IDE agent must adapt this to the project's async runtime and existing error types. Do not add a second runtime or duplicate the current provider/tool/channel registries without evidence.

## 2.4 Adapter call contract

Every adapter invocation should include:
- request ID / correlation ID;
- adapter ID and version;
- capability name;
- scoped permission context;
- deadline/timeout;
- cancellation token or cancellation message;
- structured result/error;
- trace/log context.

Errors must distinguish:
- invalid input;
- missing credentials;
- permission denied;
- remote service failure;
- timeout;
- adapter crash;
- incompatible protocol;
- rate limit;
- cancellation.

## 2.5 Lifecycle semantics

**Start**
- idempotent;
- validate config and permissions;
- create one worker only;
- register only after successful initialization and health check;
- rollback partial startup.

**Stop**
- stop accepting new calls;
- mark draining;
- wait for in-flight work up to deadline;
- cancel/terminate remaining work safely;
- prevent outbound sends after stopped;
- remove or replace live registry handle.

**Detach**
- remove adapter from live registry;
- preserve package and metadata unless user requests uninstall;
- ensure no new calls can reach it.

**Uninstall**
- require explicit authorization;
- detach first;
- stop workers;
- remove package only after verifying no active references;
- preserve audit history and user-owned data unless explicitly requested.

**Upgrade**
- side-by-side staging;
- verify and health-check new version;
- atomic registry swap;
- drain old version;
- rollback if activation fails.

## 2.6 20 startup slots

See `09_STARTUP_ADAPTER_SLOTS.md`. Slots must be data-driven, not 20 separate hardcoded lifecycle implementations.

## 2.7 Compatibility

Use explicit protocol version negotiation. Unknown major versions fail closed. Minor versions may be compatible only if the compatibility policy says so. Never silently reinterpret a capability or permission.
