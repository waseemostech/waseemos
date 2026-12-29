# Adapter runtime diagrams

These diagrams distinguish code present in this workspace from deferred adapter lifecycle work. Green nodes describe current source-backed behavior; amber nodes describe work that has no implementation in this repository yet.

## Current runtime and deferred lifecycle

```mermaid
flowchart LR
  Client[CLI / TUI / Web] -->|authenticated RPC| Gateway[Gateway]
  Gateway --> Catalog[Read-only slot catalog]
  Gateway --> Trust[SQLite trust and exact grants]
  Gateway --> Store[Immutable content-addressed package store]
  Gateway --> Host[One-shot bounded WASI host]
  CLI[CLI package commands] --> Trust
  CLI --> Store
  CLI --> Host
  Gateway --> Channels[Existing typed channel manager]
  Gateway --> Agent[Agent and tool runtime]
  Agent --> Providers[Provider factory]
  Agent --> Tools[Registered tools]

  subgraph Deferred[Deferred lifecycle capabilities]
    Bindings[Mutable slot bindings]
    Lifecycle[Persistent start / stop / health]
    Broker[Credential and service broker]
    Journal[Crash recovery and lifecycle journal]
    Upgrade[Upgrade and rollback]
  end

  classDef current fill:#e7f4e4,stroke:#2f7d32,color:#173d1a;
  classDef deferred fill:#fff2cc,stroke:#a87500,color:#3d2b00;
  class Client,Gateway,Catalog,Trust,Store,Host,CLI,Channels,Agent,Providers,Tools current;
  class Bindings,Lifecycle,Broker,Journal,Upgrade deferred;
```

The slot catalog reports source-backed availability facts. Package presence or a successful one-shot call does not claim a persistent connection.

## One-shot package call and failure path

```mermaid
sequenceDiagram
  actor Operator
  participant Client as CLI / authenticated Gateway RPC
  participant Trust as TrustStore
  participant Store as PackageStore
  participant Host as Restricted WASI host

  Operator->>Client: Run exact package ID and version
  Client->>Trust: Authorize current signed grant and requested permissions
  Trust-->>Client: Allow or deny
  alt Grant denied, expired, revoked, or stale
    Client-->>Operator: Return authorization error; do not execute
  else Grant allows this exact call
    Client->>Store: Load immutable package and recheck digest/manifest
    Store-->>Client: Verified module or integrity error
    Client->>Host: Start fresh one-shot WASI instance with bounded JSON input
    Host-->>Client: Bounded JSON output or execution error
    Client-->>Operator: Return this call result; no persistent active state
  end

  Note over Host: No host network, filesystem preopens, credentials, or inherited environment.
```

## Channel actor shutdown ordering

See [03_channel_actor_stop_order.mmd](03_channel_actor_stop_order.mmd) for the implemented admission, queue, drain and stop order.

## Source files

- [01_existing_to_target.mmd](01_existing_to_target.mmd)
- [02_adapter_rollout.mmd](02_adapter_rollout.mmd)
- [03_channel_actor_stop_order.mmd](03_channel_actor_stop_order.mmd)
- [Adapter docs index](../README.md)
- [Architecture overview](../01_ARCHITECTURE.md)
