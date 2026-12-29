# 3. Security and Trust Model

> **Current implementation:** `waseemos-adapters` persists trusted public keys, signed approvals, revocations, policy revision and exact-version permission grants in SQLite. The immutable package store verifies approved package bytes, and both the CLI and authenticated Gateway can run a bounded one-shot WASI package after rechecking its exact permission grant. There is no private signing-key service, persistent adapter lifecycle, service/network capability broker or hostile same-user isolation.

## 3.1 Three distinct security mechanisms

Do not treat a 256-bit hash as a secret or authentication token.

1. **SHA-256 fingerprint:** identifies exact bytes of a package/artifact and detects modification.
2. **Ed25519 signature:** proves the package was approved by the Core's trusted signing authority.
3. **Capability token / grant:** authorizes a specific adapter to perform specific operations for a limited time and scope.

The package fingerprint is not a password. Do not embed a reusable secret in the adapter binary.

## 3.2 Package identity record

Store:
- adapter ID;
- semantic version;
- adapter API version;
- target platform and architecture;
- SHA-256 of canonical package contents;
- SHA-256 of executable artifact;
- signing key ID;
- Ed25519 signature;
- build provenance;
- test report digest;
- approved capabilities;
- permission grant ID;
- creation and approval timestamps.

Canonicalize archive ordering, path separators and metadata before hashing. Define exactly which files are covered by the package digest.

### Deterministic digest procedure to adopt

The Spark v2 export defines this candidate algorithm. It is reference-export behavior, not implemented WaseemOS behavior:

1. Walk the package root without following symlinks. Reject symlinks and special files. Include each regular file, including the manifest.
2. For each file, record its POSIX relative path, byte length, and SHA-256 of its bytes. Sort records by path using one specified byte ordering.
3. Encode UTF-8 with LF line endings and a final LF. The canonical tree text is `waseemos-tree-v2\n`, followed by one `<file_sha256>\t<byte_size>\t<relative_path>\n` record per sorted file.
4. Compute `tree_digest = SHA256(canonical_tree_text)`.
5. Compute `manifest_digest = SHA256(canonical_manifest_utf8)`. The serializer must be deterministic across platforms: fixed field order, normalized line endings and documented string/number formatting. A parse/serialize round-trip must produce identical bytes.
6. Compute `package_digest = SHA256("waseemos-package-v2\n" + manifest_digest + "\n" + tree_digest + "\n")`.
7. For a local artifact, compute `artifact_digest = SHA256(entrypoint_bytes)`. A remote adapter has no local artifact digest.

Recompute all applicable digests from staged or installed bytes during validation, install, activation and upgrade. A mismatch fails closed. Symlink traversal, path aliases, Unicode normalization, case-folding on Windows and record sort ordering must be explicitly specified and covered by cross-platform vectors before this becomes a production format.

### Approval record

The proposed `waseemos.approval.v2` body binds adapter ID/version/platform/kind; manifest, tree, package and artifact digests; exact capability and permission lists; policy revision; test-report digest; key ID; and approval timestamp. Ed25519 signs the exact canonical JSON body, excluding the signature field. The schema must define field order and encoding; changing signed fields requires a schema version change. `key_id` is the first 16 lowercase hex characters of SHA-256 over the Ed25519 public key. Verification checks signature, trusted and non-revoked key, all recomputed digests, and exact capability/permission equality. This is design input from Spark v2, not a local implementation claim.

## 3.3 Signing authority

- Private signing key must remain outside adapter workspace and build sandbox.
- Prefer OS-protected key storage or a dedicated signing service.
- Agent may request approval; it must not read or export private key material.
- Signing service independently verifies policy, test evidence, package digest and requested permissions.
- Key rotation and revocation must be supported.
- Development/test keys must never be treated as production trust roots.

## 3.4 Permission model

Use capability-based permissions, not a broad "trusted adapter" boolean.

Examples:
- `network:https://api.vendor.example`
- `filesystem:read:/workspace/project`
- `filesystem:write:/workspace/adapter-data`
- `browser:tabs.read`
- `browser:tabs.control`
- `process:spawn:approved-toolchain`
- `os:notifications`
- `messaging:send:telegram`
- `secrets:read:telegram.bot_token`

Default deny. Ask for user approval when a capability is consequential, sensitive or broader than the pre-approved policy. Keep secrets in a credential vault; pass short-lived handles, not plaintext secrets, wherever possible.

The proposed strict grammar is `scheme:target` for schemes without an action and `scheme:action:target` for action-based schemes. Wildcards are rejected. Candidate schemes are:

| Scheme | Form and scope rule |
|---|---|
| `network` | `network:https://host[/path]`; compare scheme/host/port origin, then an optional path prefix at a path boundary. Reject user-info and `..`. Loopback HTTP is only allowed for an explicitly approved local endpoint. |
| `filesystem` | `filesystem:read:/absolute/path` or `filesystem:write:/absolute/path`; the grant must have the same action and a normalized path-prefix boundary. Reject traversal and paths outside the configured root. |
| `secrets` | `secrets:read:<secret-name>`; exact named handle only. |
| `process` | `process:spawn:<allowlisted-tool-name>`; exact executable/tool allowlist entry. |
| `browser` | `browser:<action>` with one enumerated browser action, such as `tabs.read`, `tabs.control`, `page.navigate`, `page.dom.read`, or `download`. |
| Other typed schemes | `os`, `messaging`, `database`, `device`, `media`, `voice`, `vision`, `notifications`, and `custom` use a documented action/target token and exact matching unless a narrower scope rule is explicitly defined. |

Policy evaluation order per permission is `deny` -> `require_approval` -> `auto_approve` -> default deny. Any denied permission denies the package; any unresolved approval requirement blocks activation. A risk score may rank approval prompts, but never overrides deny, grant coverage, signature verification or platform checks. Adapter kind, platform and maximum permission count are policy constraints too. At activation, grants must cover every declared capability and permission for the exact adapter version. At every call, check the exact version, capability, named permission (required when permissions are declared), expiry and revocation.

## 3.5 Sandbox levels

Preferred order:
1. WASM/WASI with explicit imports/capabilities;
2. separate native child process with OS-level restrictions;
3. remote adapter over authenticated, scoped protocol;
4. in-process native code only for reviewed, trusted built-ins.

Never compile and then load arbitrary generated Rust dynamic libraries directly into the Core process. Native Rust code can have full process privileges and memory safety assumptions do not protect against malicious logic.

## 3.6 Build isolation

Build worker:
- dedicated workspace per build;
- no access to Core secrets;
- restricted network by default;
- dependency allowlist/cache policy;
- resource limits and build timeout;
- capture compiler/test output;
- generate software bill of materials where practical;
- scan dependencies and licenses;
- produce reproducible-build metadata where feasible;
- clean temporary files after retention period.

## 3.7 Risk gates

A generated adapter must not become active if:
- manifest invalid;
- unsupported API version;
- tests fail;
- signature invalid;
- requested permissions exceed policy;
- dependency is blocked;
- artifact digest changes after signing;
- target platform mismatch;
- sandbox unavailable for an untrusted native artifact.

## 3.8 Audit trail

Append-only events:
- discovered;
- skill generated/updated;
- build started/completed;
- tests passed/failed;
- fingerprint computed;
- approval requested/granted/denied;
- adapter started/stopped/updated/rolled back;
- permission granted/revoked;
- crash/recovery.

Never log tokens, passwords, private keys, or sensitive payloads.

### Unresolved production owners

WaseemOS currently has config/environment secrets and a mounted gateway-token helper, not the adapter credential-vault handle contract above. The package signing key location, durable grant store, revocation distribution, audit retention and crash-safe journal owner must be selected before implementation. Do not infer them from existing command approvals or subsystem SQLite databases.
