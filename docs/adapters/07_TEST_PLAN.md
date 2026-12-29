# Test Plan and Release Gates

This is an acceptance plan, not evidence that the adapter ecosystem is implemented. A test count from the Spark reference package is not a WaseemOS result.

## Phase 0 document verification

- Every planned subsystem maps to current source or is explicitly labelled proposed.
- All referenced local paths and diagram source files exist.
- Existing systems and the target design are distinguished in every status table.
- No phase is marked complete solely because its design or reference implementation exists.

## Phase 1 contract acceptance

- Stable identity, status vocabulary, lifecycle transitions and structured errors are specified.
- Channel, provider, tool and skill contracts remain distinct.
- Stop/send ordering, restart behavior and lock scope are precise.
- RPC compatibility and persistence ownership are recorded.
- Security boundaries and unsupported-host behavior have named failure paths.

## Phase 2 channel bridge acceptance

- Start is idempotent under concurrent calls; successful stop preserves restart through the same actor.
- A send after stop is rejected centrally with the chosen stable error.
- A send during startup is rejected until the adapter confirms connected.
- A channel can be restarted after stop.
- A send accepted before stop completes before the stop marker, or stop reports its timeout/failure.
- Concurrent starts do not create duplicate workers.
- A blocked operation on one channel does not block another channel.
- Failed start cleanup is attempted; failed stop is surfaced and leaves send admission closed.
- A full mailbox returns `Overloaded`; actor closure is surfaced and shutdown joins or aborts owner tasks.
- Existing channels.start, channels.stop and status APIs remain compatible.
- Strict all-target/all-feature Clippy and the channel, gateway lifecycle and CLI channel suites pass.

## Later adapter acceptance

- Phase 4: canonical digest vectors are deterministic; signature tampering, unknown/revoked keys, expired or wrong-version grants and permission escalation fail closed; durable trust/grant state follows the defined restart behavior.
- Phase 5: installed package bytes are immutable and revalidated; path/symlink escapes are rejected; no host starts when trust, grants, platform or API checks fail; the selected host passes lifecycle/concurrency/resource conformance.
- Phase 6: transition crash injection, corrupt journal recovery, interrupted update, failed candidate health, drain and rollback preserve truthful status and the previous healthy version.
- Slot persistence never overwrites user bindings and never implies connectivity.
- Tampered packages, untrusted keys, revoked/expired grants and permission escalation are rejected.
- Build worker enforces operation allowlists, workspace containment, timeout, output bounds and secret redaction.
- Each execution host passes a shared conformance harness.
- Each platform support claim has target-specific CI evidence.
