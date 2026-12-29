# Phase 1 RFC: Existing Channel Host Contract

**Status:** Phase 2 channel-manager contract implemented and verified; see the evidence artifact below.
**Scope:** First safe adapter integration boundary over existing WaseemOS `Channel` implementations.

## 1. Decision summary

| Decision | Phase 1 contract | Reason |
|---|---|---|
| First integration | A typed bridge over `waseemos_channels::Channel` and the existing `ChannelManager` API. | Channels already support runtime start/stop and all seven real network integrations use this owner. |
| First product surface | Preserve existing `channels.*` RPC, CLI and UI. Do not expose `adapters.*` or claim installable packages in this slice. | Keeps current behavior stable while the host boundary is proven. |
| Channel instance owner | One actor task owns each `Box<dyn Channel>` and processes a bounded mailbox of 16 commands. | Removes the per-channel Tokio mutex held across network `.await` calls and serializes mutable lifecycle operations. |
| Registry lock | Keep the `RwLock<HashMap<ChannelKind, Arc<ManagedChannel>>>` only for brief lookup/insert/remove/snapshot operations. | No registry-map guard or async mutex guard crosses channel I/O (`WORK.md` G5). |
| Outbound admission | Admit a send only while the channel is in a real connected/accepting state. A stopped or stopping channel returns `WaseemError::ChannelNotConnected`. | Prevents stateless HTTP adapters from sending after `channels.stop`. |
| Mailbox pressure | Bounded per-channel mailbox. If a send cannot be queued immediately, return `WaseemError::Overloaded` with the channel kind and retry guidance. Never silently drop a send. | Backpressure is explicit and one slow integration cannot consume unbounded memory. |
| Stop ordering | Close admission first. Drain commands accepted before the close, then call the channel's real `stop`. Later sends are rejected. | Gives stop/send a deterministic boundary without holding a lock across I/O. |
| Restart | Keep the registered handle and actor after a normal stop; a later start runs through the same owner. | Preserves the current registered-for-restart behavior. |
| Status | Report the actor's last published connected state and diagnostics. Snapshots have no timestamp and can lag while channel I/O is in flight. | Prevents a slot or actor task from being presented as a live platform connection. |
| Package trust | No arbitrary external code, package installation, signature or grant is introduced in this phase. Existing built-in channel implementations remain the only executable code. | Avoids calling a typed channel bridge a general untrusted adapter host. |
| Slot catalog | Keep Spark's 20 base entries and add `signal`, `imessage` and `bluebubbles` as WaseemOS channel entries: 23 proposed identities. | Preserves all current network channel kinds without deleting or hiding base capabilities. |

## 2. Implemented boundary

`ChannelManager` stores each implementation as `Arc<ManagedChannel>` and a global `RwLock` map. A per-channel actor owns the `Box<dyn Channel>`; manager calls use a bounded Tokio mailbox. The only admission mutex is a short `std::sync::Mutex` protecting a boolean, generation counter and enqueue ordering. No manager or admission lock is held across channel I/O.

`stop_channel` closes admission and queues its stop marker behind commands already admitted; the actor drains those sends, stops the implementation and retains the registration for restart. A send racing with stop is either accepted before admission closes or rejected afterward. Startup keeps admission closed until `start` succeeds and `is_connected()` confirms the connected state. A full send mailbox or payload budget returns `Overloaded`.

Outbound commands share a 64 MiB byte budget, including message text/media and target length plus a 512-byte per-command allowance. Send dispatch has a 60-second timeout. Lifecycle calls have a 30-second timeout; control enqueue waits at most 30 seconds; control replies wait up to 36 seconds; shutdown joins for up to five seconds and aborts a stuck owner with an error. Status is the last actor-published snapshot and may lag while an operation is in flight. These limits are constants, not runtime configuration.

## 3. Actor and mailbox design

The registry stores a lightweight handle with a bounded command sender and a short synchronous admission gate. The actor owns the channel object and is the only code that calls its async methods. The gate is held only while checking state and enqueueing a command; it is never held during an `.await`.

Proposed command families:

| Command | Actor action | Reply/state rule |
|---|---|---|
| `Start(event_tx)` | Await `Channel::start` with the existing lifecycle deadline. | Publish accepting/connected only after real success. Return the original channel error on failure. |
| `Send(target, message)` | Skip a queued command if its reply receiver was cancelled before dispatch; otherwise await `Channel::send_message` in actor order. | Return its actual result. Cancellation after dispatch begins cannot guarantee external delivery was cancelled. |
| `Stop` | Await `Channel::stop` after previously accepted sends. | Confirm stopped only after real success. A timeout remains a timeout/uncertain state, never a false stopped success. |
| `Logout` | Check `supports_logout`, then call real `logout`. | Unsupported logout returns the current explicit error; it must not be reported as a disconnect/unlink success. |
| `Diagnostics` | Read a bounded actor snapshot or the last published diagnostic snapshot. | Snapshot includes observation time; stale/unavailable data is named. |

### Admission and stop sequence

1. `send_message` resolves the handle under a short map read, releases the map guard, computes the command weight and attempts to reserve the shared payload budget.
2. Under the admission gate, it rejects a non-accepting channel with `ChannelNotConnected`; otherwise it uses non-blocking mailbox send. A full queue returns `Overloaded`.
3. `start_channel` queues `Start` without opening admission. The actor opens admission only after the implementation reports connected following successful start.
4. `stop_channel` first reserves a mailbox slot without holding the gate. It then enters the gate, closes admission and enqueues `Stop` using the reserved slot. Sends already queued remain ahead of the stop marker; no send can enqueue after admission closes.
5. The actor completes admitted sends in order, calls the real channel stop method, publishes the latest state and replies. Failure or timeout is surfaced; admission remains closed.
6. A later successful `start_channel` reopens admission through the same actor and registration.

See `diagrams/03_channel_actor_stop_order.mmd` for the sequence. `CHANNEL_QUEUE_CAPACITY` is a fixed constant of 16; `GLOBAL_OUTBOUND_BUDGET_BYTES` is 64 MiB. Neither is currently exposed in config. No unbounded channel is used.

## 4. State and error contract

For this bridge, runtime state is deliberately small and distinct from future package/slot states. The implementation does not persist or expose the design-state labels below as an enum:

`REGISTERED_STOPPED -> STARTING -> CONNECTED -> CLOSING_ADMISSION -> DRAINING -> REGISTERED_STOPPED`

Start and stop commands are serialized by the actor. Start errors preserve the adapter error; if start reports success without connected state, the manager returns a channel error and does not open admission. Stop timeout/failure leaves the handle non-accepting and reports the unresolved error; callers can retry stop. Owner-task closure is returned as a channel error and `channels.status` marks the unavailable owner disconnected. Restart uses the retained owner after a normal stop.

Existing WaseemOS `WaseemError` variants are used first: `ChannelNotConnected` for stopped/non-accepting send, `Overloaded` for full mailbox, and `Channel { channel, message }` for channel failure/timeout. Add a new variant only if existing wire error mapping cannot distinguish the result without brittle message parsing. Do not add a second, adapter-only error hierarchy to the channel API.

## 5. Compatibility and ownership boundaries

- Keep `Channel` as the typed channel contract and keep channel creation/configuration in the existing Gateway owner.
- Preserve existing `channels.start`, `channels.stop`, `channels.status`, send, logout and CLI behavior except for correcting stopped sends to fail and exposing real timeout/backpressure errors.
- The Gateway event sender passed to `start` must remain the live sender owned by the running Gateway. A started channel without the real event route is not a successful integration.
- Keep provider, agent-tool, skill-pack, package-store, trust-authority and build-worker contracts out of this first bridge.
- Do not persist adapter package state or introduce new database migrations in this slice. Existing config persistence remains the owner of channel enabled flags; a persistence change requires a separate migration plan.
- Startup failure cleanup, actor task join/abort ownership and shutdown ordering must satisfy `WORK.md` G6. No detached task or dropped `JoinHandle` is acceptable.

## 6. Phase 2 evidence

Use deterministic test-only `Channel` fixtures with barriers; do not add product simulators.

Verified locally: stopped-send rejection; startup admission stays closed until connected; accepted-send drain and restart; concurrent starts and saturated concurrent stops; queued-send cancellation before dispatch; cross-channel isolation for blocked start/send; full-mailbox `Overloaded`; failed start cleanup; failed and timed-out stop reporting; timed-out start cleanup; actor panic/closure error; actor join and registration removal on normal shutdown; logout unsupported behavior; existing gateway lifecycle persistence over local WebSocket; CLI logout/help behavior; all channel crate tests.

Workspace verification passed: `cargo fmt --all -- --check`; `cargo test --workspace --all-targets --locked` (60 suites, 398 passed, 0 failed, 7 ignored); `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`; and `cargo build --workspace --all-targets --locked`. `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0` were used because the drive had only 51 MiB free after 44.2 GiB of existing build output; the output directory was cleared and the gates were rerun. See `../../verification/verification-p2-channel-actor-2026-12-28.json` for the exact results and artifact hash.

No live account delivery was performed or claimed. Adapter behavior against external credentials remains outside this workspace test evidence.

## 7. Explicitly deferred

Installable third-party packages, arbitrary native code, WASM runtime, signatures, grants, policy UI, durable lifecycle journal, generic `adapters.*` RPC, remote build workers, canary rollout, tenant quotas and non-channel hosts remain later phases. Their ownership and security decisions are not silently implied by this Channel contract.
