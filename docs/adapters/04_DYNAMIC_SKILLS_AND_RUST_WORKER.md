# 4. Dynamic Skills and Rust Build Worker

> **Status:** Target workflow only. Current skills are loaded for new runs, and Docker-backed sandbox_exec is a separate command tool. Neither is the versioned adapter skill registry or restricted Rust Build Worker described below.

## 4.1 Core distinction

A skill is a versioned instruction/workflow package. It can tell the agent:
- when to use Rust;
- how to structure an adapter crate;
- how to invoke the build worker;
- which tests to run;
- how to interpret errors;
- how to package and request approval.

A skill cannot itself provide:
- a Rust compiler;
- Cargo;
- filesystem access;
- process execution;
- network access;
- signing key access;
- Android SDK/NDK;
- Windows linker.

Those are real runtime capabilities and must be provisioned separately.

## 4.2 Startup capabilities

At startup, expose a capability inventory:
- filesystem workspace API;
- restricted command/build API;
- Rust toolchain detection;
- target availability;
- test runner;
- package builder;
- fingerprint service;
- signature request service;
- adapter manager RPC;
- skill registry hot-reload API.

If a toolchain is missing, report `toolchain_missing` and provide an installation/setup requirement. Do not pretend a build occurred.

## 4.3 On-demand Rust workflow skill

When the Core Agent determines adapter development is needed:

1. Search installed skills for an applicable workflow.
2. If absent, generate `rust-adapter-developer` in a staging skill directory.
3. Validate required metadata, allowed tool names, instructions and version.
4. Check skill for unsafe instructions or unauthorized capability escalation.
5. Register through Skill Registry's runtime reload API.
6. Verify the new skill is visible to a fresh agent task without gateway restart.
7. Use the skill to create a project in a dedicated build workspace.

Suggested skill sections:
- purpose and trigger conditions;
- repository inspection requirements;
- Rust project conventions;
- adapter API contract;
- build target selection;
- test requirements;
- security and permission checklist;
- packaging and fingerprinting;
- error recovery;
- forbidden actions;
- evidence/reporting format.

### Proposed skill package validation contract

The Spark v2 export proposes one `SKILL.md` with `+++` TOML frontmatter followed by Markdown instructions. Fields are `skill_id` (lowercase kebab-case), semantic `version`, `title`, `description`, non-empty `allowed_tools`, `requested_capabilities`, `min_core_version`, `requires_toolchain`, and optional `provenance`. Validate metadata, version compatibility, body length, every tool/capability against live catalogs, and any tool named in the body against `allowed_tools`. Return all validation issues together. Reject unsafe instructions that ask to bypass tests/policy, disable audit or sandbox, expose private keys, alter trust roots, self-approve, or self-grant.

These are target rules. Current workspace/plugin skill loading does not establish this catalog or policy contract. Skill content never adds tools, credentials or permissions by naming them.

## 4.4 Skill lifecycle

`DRAFT -> VALIDATING -> REGISTERED -> ACTIVE -> DEPRECATED`

- Skills are data/instructions, not executable plugins.
- Skill updates are versioned and atomic.
- Existing agent runs may retain their loaded skill snapshot; new runs see the new version. Provide explicit refresh for an active run only if safe.
- A failed skill reload leaves the previous version active.
- Skills cannot grant themselves new tools or permissions.
- Skill instructions must reference actual registered tools; no fictional tool names.

## 4.5 Rust build worker API

Expose a narrow interface such as:
- `toolchain_info(targets)`
- `create_project(template, workspace_id)`
- `write_project_file(workspace_id, relative_path, content)`
- `cargo_check(workspace_id, target)`
- `cargo_test(workspace_id, target)`
- `cargo_build(workspace_id, target, profile)`
- `package_artifact(workspace_id, manifest)`
- `collect_build_report(build_id)`

These are conceptual operations. Map them to actual project tools. Do not expose arbitrary unrestricted shell to the agent.

The proposed bounded operation set is `toolchain_info`, `create_project`, `write_file`, `cargo_check`, `cargo_test`, `cargo_build`, and `report`. Workspace IDs are validated and all writes resolve beneath the worker root. `create_project` accepts only named templates. `write_file` takes a relative path and has a configured per-file size ceiling. Cargo runs offline by default, with a cleared/allowlisted environment, an operation timeout that kills the child, bounded redacted stdout/stderr tails, and structured exit status. A missing executable yields `TOOLCHAIN_MISSING`; a timeout or nonzero exit is a failed report, never a successful build.

The proposed `BuildReport` records build/workspace IDs, operation, success, exit code, timeout flag, duration, bounded/redacted output tails, artifact paths/digests and a digest over canonical report fields. No arbitrary shell passthrough, gateway environment, signing key, or unrestricted network belongs in this API. The worker boundary and OS isolation need an implementation-specific threat review; a restricted API alone does not prove process isolation.

## 4.6 Build workflow

- inspect existing adapter examples and API;
- generate source;
- run formatter;
- run static checks;
- run unit tests;
- run protocol/fixture tests;
- compile for target;
- package;
- calculate digest;
- request Core signature;
- ask for any missing user authorization;
- activate using Adapter Manager.

## 4.7 Self-improvement boundaries

The agent may create skills and adapter packages. It must not:
- rewrite Core policy or trust roots;
- change signing keys;
- silently grant itself capabilities;
- bypass tests;
- mark a failed build as successful;
- disable audit logs;
- modify the live adapter while it is serving calls.

Core upgrades remain a separately reviewed and rollback-capable process.

## 4.8 Lifecycle and failure guarantees

Proposed skill states are `DRAFT -> VALIDATING -> REGISTERED -> ACTIVE -> DEPRECATED`. Registration writes a validated immutable ID/version into a staging directory and atomically renames it into the skill root. Re-registering identical bytes may be idempotent; different bytes under the same ID/version must fail. Reload validates before replacing the active in-memory record; a failed reload keeps the prior record. Rescan discovers externally written versions only after the same validation. Fresh runs see the current active map; an in-flight run may keep its prior snapshot. These guarantees are not present in WaseemOS merely because current plugins can be installed or enabled.
