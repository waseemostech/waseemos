#!/usr/bin/env python3
"""Offline documentation, protocol and backlog consistency checks."""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from urllib.parse import unquote


DOCS = ("README.md", "ARCHITECTURE.md", "WORK.md")
LINK = re.compile(r"!?\[[^\]]*\]\(\s*(<[^>]+>|[^\s)]+)")
BACKLOG_ID = re.compile(r"W-P\d-\d{2}")
METHODS_START = "<!-- live-ws-methods:start -->"
METHODS_END = "<!-- live-ws-methods:end -->"


def markdown_files(root: Path) -> list[Path]:
    files = [root / name for name in DOCS]
    files.append(root / "verification/README.md")
    files.extend(sorted((root / "docs").rglob("*.md")))
    return [path for path in files if path.is_file()]


def without_code(text: str) -> str:
    lines: list[str] = []
    fenced = False
    marker = ""
    for line in text.splitlines():
        stripped = line.lstrip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            current = stripped[:3]
            if not fenced:
                fenced, marker = True, current
            elif current == marker:
                fenced = False
            continue
        if not fenced:
            lines.append(line)
    return "\n".join(lines)


def check_links(root: Path) -> tuple[list[str], int]:
    errors: list[str] = []
    count = 0
    root = root.resolve()
    for document in markdown_files(root):
        text = without_code(document.read_text(encoding="utf-8"))
        text = re.sub(r"`+[^`]*`+", "", text)
        for match in LINK.finditer(text):
            target = match.group(1).strip("<>")
            if not target or target.startswith(("#", "https://", "http://", "mailto:", "tel:")):
                continue
            path_part = unquote(target.split("#", 1)[0]).split("?", 1)[0]
            if not path_part:
                continue
            candidate = (document.parent / path_part).resolve()
            count += 1
            try:
                candidate.relative_to(root)
            except ValueError:
                errors.append(f"{document.relative_to(root)}: link escapes repository: {target}")
                continue
            if not candidate.exists():
                errors.append(f"{document.relative_to(root)}: missing relative link: {target}")
    return errors, count


def parse_live_methods(root: Path) -> tuple[list[str], list[str]]:
    protocol = (root / "crates/waseemos-gateway/src/protocol.rs").read_text(encoding="utf-8")
    match = re.search(r"pub const LIVE_METHODS:\s*&\[&str\]\s*=\s*&\[(.*?)\];", protocol, re.S)
    if not match:
        return [], ["protocol.rs: LIVE_METHODS constant not found"]
    source = re.findall(r'"([^"\n]+)"', match.group(1))

    readme = (root / "README.md").read_text(encoding="utf-8")
    if METHODS_START not in readme or METHODS_END not in readme:
        return [], ["README.md: live WebSocket method markers are missing"]
    block = readme.split(METHODS_START, 1)[1].split(METHODS_END, 1)[0]
    documented = re.findall(r"`([^`]+)`", block)
    errors: list[str] = []
    if len(source) != len(set(source)):
        errors.append("protocol.rs: LIVE_METHODS contains duplicates")
    if len(documented) != len(set(documented)):
        errors.append("README.md: live WebSocket method block contains duplicates")
    missing = sorted(set(source) - set(documented))
    extra = sorted(set(documented) - set(source))
    if missing:
        errors.append("README.md: undocumented live WS methods: " + ", ".join(missing))
    if extra:
        errors.append("README.md: stale live WS methods: " + ", ".join(extra))
    return source, errors


def check_compose_image_pins(root: Path) -> list[str]:
    errors: list[str] = []
    # External Compose images must resolve immutably; locally built services
    # intentionally use their build tag and are not registry inputs.
    for compose_name in ("compose.yaml", "compose.ollama.yaml"):
        compose_path = root / compose_name
        if not compose_path.exists():
            continue
        for line_number, line in enumerate(
            compose_path.read_text(encoding="utf-8").splitlines(), start=1
        ):
            match = re.match(r"^\s*image:\s*([^\s#]+)", line)
            if not match:
                continue
            image = match.group(1)
            if image == "waseemos-rust:local":
                continue
            if not re.search(r"@sha256:[0-9a-f]{64}$", image):
                errors.append(
                    f"{compose_name}:{line_number}: external image must be pinned by digest"
                )
    return errors


def check_agent_defaults(root: Path) -> list[str]:
    """Keep the documented AgentConfig defaults aligned with Rust defaults."""
    schema_path = root / "crates/waseemos-config/src/schema.rs"
    schema = schema_path.read_text(encoding="utf-8")
    default = schema.split("impl Default for AgentConfig", 1)
    if len(default) != 2:
        return ["schema.rs: AgentConfig Default implementation not found"]
    default = default[1].split("impl ", 1)[0]
    source_values = dict(
        re.findall(r'^\s*(\w+)\s*:\s*([^,\n]+),', default, re.M)
    )
    readme = (root / "README.md").read_text(encoding="utf-8")
    match = re.search(r"`AgentConfig` defaults[^\n]*", readme)
    if not match:
        return ["README.md: AgentConfig defaults line not found"]
    documented_values = dict(
        re.findall(r"`(\w+):\s*([^`]+)`", match.group(0))
    )
    errors: list[str] = []
    for key in ("access", "coding_mode", "max_rounds", "context_tokens", "response_timeout_secs", "max_tokens", "model", "thinking", "exec_approval_required"):
        source_value = source_values.get(key)
        documented_value = documented_values.get(key)
        if source_value is None or documented_value is None:
            errors.append(f"AgentConfig default missing from source or README: {key}")
            continue
        source_value = source_value.strip().removesuffix(".to_string()")
        documented_value = documented_value.strip().strip('"')
        if source_value.startswith('"') and source_value.endswith('"'):
            source_value = source_value[1:-1]
        elif source_value == "None":
            source_value = "null"
        elif source_value.startswith("AgentAccess::"):
            source_value = source_value.removeprefix("AgentAccess::").lower()
        if source_value != documented_value:
            errors.append(
                f"AgentConfig default drift for {key}: schema={source_value}, README={documented_value}"
            )
    return errors


def check_web_asset_allowlist(root: Path) -> list[str]:
    """Keep the embedded asset count in public docs aligned with source."""
    source = (root / "crates/waseemos-web/src/assets.rs").read_text(encoding="utf-8")
    entries = re.findall(r'^\s*"([^"\n]+)"\s*=>\s*\(', source, re.M)
    errors: list[str] = []
    if not entries:
        return ["assets.rs: fixed asset allowlist entries were not found"]
    if len(entries) != len(set(entries)):
        errors.append("assets.rs: fixed asset allowlist contains duplicate paths")
    docs = {
        "README.md fixed file allowlist": re.search(
            r"fixed \*\*(\d+)-file\*\* allowlist", (root / "README.md").read_text(encoding="utf-8")
        ),
        "README.md route asset allowlist": re.search(
            r"(\d+)-asset allowlist", (root / "README.md").read_text(encoding="utf-8")
        ),
        "ARCHITECTURE.md asset allowlist": re.search(
            r"(\d+)-entry allowlist", (root / "ARCHITECTURE.md").read_text(encoding="utf-8")
        ),
    }
    for label, match in docs.items():
        if not match:
            errors.append(f"{label}: documented count not found")
        elif int(match.group(1)) != len(entries):
            errors.append(f"{label}: says {match.group(1)}, source has {len(entries)}")
    return errors


def check_channel_metadata(root: Path) -> list[str]:
    """Check documented channel wire names and adapter set against Rust."""
    source = (root / "crates/waseemos-types/src/channel.rs").read_text(encoding="utf-8")
    match = re.search(r"pub fn as_str\(&self\).*?match self \{(.*?)\n\s*\}", source, re.S)
    if not match:
        return ["channel.rs: ChannelKind::as_str mapping not found"]
    names = dict(re.findall(r'Self::(\w+)\s*=>\s*"([^"]+)"', match.group(1)))
    adapter_match = re.search(
        r"pub const ADAPTER_CHANNELS:\s*\[ChannelKind;\s*\d+\]\s*=\s*&?\[(.*?)\];",
        source,
        re.S,
    )
    if not adapter_match:
        return ["channel.rs: ADAPTER_CHANNELS set not found"]
    adapters = [names[variant] for variant in re.findall(r"Self::(\w+)", adapter_match.group(1)) if variant in names]
    readme = (root / "README.md").read_text(encoding="utf-8")
    errors: list[str] = []
    for name in names.values():
        if f'`"{name}"`' not in readme:
            errors.append(f"README.md: ChannelKind wire name is undocumented: {name}")
    row = re.search(
        r"^\| \*\*\d+ adapters wired into gateway\*\*[^\n]*\| ([^.]*)\.",
        readme,
        re.M,
    )
    if not row:
        errors.append("README.md: wired channel adapter list not found")
    else:
        documented_adapters = re.findall(r"`([^`]+)`", row.group(1))
        if len(documented_adapters) != len(set(documented_adapters)):
            errors.append("README.md: wired channel adapter list contains duplicates")
        if set(documented_adapters) != set(adapters):
            errors.append(
                "README.md: wired channel adapter drift; "
                f"missing={sorted(set(adapters) - set(documented_adapters))}, "
                f"stale={sorted(set(documented_adapters) - set(adapters))}"
            )
    return errors


def check_workflow_action_pins(root: Path) -> tuple[list[str], int]:
    """Require every external GitHub Action to be pinned to a full commit SHA."""
    errors: list[str] = []
    workflows = root / ".github" / "workflows"
    if not workflows.is_dir():
        return errors, 0
    uses_line = re.compile(r"^\s*-?\s*uses:\s*(.+?)\s*$")
    pinned = re.compile(r"^['\"]?[^@\s'\"]+@[0-9a-f]{40}['\"]?\s+#\s+v?\d")
    references = 0
    for workflow in sorted(workflows.glob("*.yml")):
        for number, line in enumerate(workflow.read_text(encoding="utf-8").splitlines(), start=1):
            match = uses_line.match(line)
            if not match:
                continue
            value = match.group(1)
            if value.startswith(("./", "docker://")):
                continue
            references += 1
            if not pinned.match(value):
                errors.append(
                    f".github/workflows/{workflow.name}:{number}: action must be pinned to a full "
                    f"commit SHA with a version comment: {value}"
                )
    return errors, references


def check_verification_layout(root: Path) -> tuple[list[str], int]:
    """Keep evidence and provenance JSON organized and parseable."""
    errors: list[str] = []
    misplaced = [
        path.name
        for path in root.iterdir()
        if path.is_file()
        and (path.name.startswith("verification-") or path.name == "branding-provenance.json")
        and path.suffix.lower() == ".json"
    ]
    for name in sorted(misplaced):
        errors.append(f"{name}: move JSON evidence/provenance into verification/")

    folder = root / "verification"
    if not folder.is_dir():
        return errors + ["verification/: folder is missing"], 0
    files = sorted(folder.glob("*.json"))
    for path in files:
        try:
            json.loads(path.read_text(encoding="utf-8-sig"))
        except (OSError, UnicodeDecodeError, ValueError) as error:
            errors.append(f"verification/{path.name}: invalid JSON: {error}")
    return errors, len(files)


def check_verification_references(root: Path) -> list[str]:
    errors: list[str] = []
    sources = markdown_files(root)
    sources.extend(root / name for name in ("IMPLEMENTATION.md", "IMPLEMENTATION_SUMMARY.md"))
    pattern = re.compile(r"(?<![A-Za-z0-9_./-])verification/[A-Za-z0-9._-]+\.json")
    for source in sources:
        if not source.is_file():
            continue
        text = source.read_text(encoding="utf-8")
        for reference in sorted(set(pattern.findall(text))):
            if not (root / reference).is_file():
                errors.append(f"{source.relative_to(root)}: missing verification reference: {reference}")
    return errors


def check_backlog(root: Path) -> tuple[list[str], int]:
    errors: list[str] = []
    work = (root / "WORK.md").read_text(encoding="utf-8")
    readme = (root / "README.md").read_text(encoding="utf-8")
    index = work.split("### Backlog index", 1)[1].split("### P0", 1)[0]
    rows = re.findall(r"^\| (W-P\d-\d{2}) \|[^\n]*\| (OPEN|CLOSED) \|$", index, re.M)
    ids = [item_id for item_id, _ in rows]
    if len(ids) != len(set(ids)):
        errors.append("WORK.md: backlog index contains duplicate IDs")

    declared = set(re.findall(r"^#### (W-P\d-\d{2})\b", work, re.M))
    indexed = set(ids)
    for item_id in sorted(indexed - declared):
        errors.append(f"WORK.md: backlog index ID has no heading: {item_id}")
    for item_id in sorted(declared - indexed):
        errors.append(f"WORK.md: backlog heading is missing from index: {item_id}")

    open_rows = {item_id for item_id, status in rows if status == "OPEN"}
    summary = re.search(r"Total `OPEN` items:\s*\*\*(\d+)\*\*", work)
    if not summary:
        errors.append("WORK.md: OPEN-item summary is missing")
    elif int(summary.group(1)) != len(open_rows):
        errors.append(f"WORK.md: OPEN summary says {summary.group(1)}, index has {len(open_rows)}")

    documented_ids = set(BACKLOG_ID.findall("\n".join(
        (root / name).read_text(encoding="utf-8") for name in DOCS[:2]
    )))
    unknown = sorted(documented_ids - declared)
    if unknown:
        errors.append("README/ARCHITECTURE: undefined backlog IDs: " + ", ".join(unknown))

    # The toolchain is a single exact version in the local file and builder image.
    toolchain = (root / "rust-toolchain.toml").read_text(encoding="utf-8")
    dockerfile = (root / "Dockerfile").read_text(encoding="utf-8")
    version = re.search(r'^channel\s*=\s*"(\d+\.\d+\.\d+)"', toolchain, re.M)
    rust_image = re.search(r"^FROM rust:(\d+\.\d+\.\d+)-bookworm@sha256:[0-9a-f]{64}", dockerfile, re.M)
    runtime_image = re.search(
        r"^FROM gcr\.io/distroless/(?:cc|static)-debian13:debug-nonroot@sha256:[0-9a-f]{64}",
        dockerfile,
        re.M,
    )
    if not version or not rust_image or version.group(1) != rust_image.group(1):
        errors.append("Dockerfile and rust-toolchain.toml must use the same exact Rust version and a pinned digest")
    if not runtime_image:
        errors.append("Dockerfile runtime image must be pinned by digest")

    return errors, len(open_rows)


def verify(root: Path) -> tuple[list[str], dict[str, int]]:
    errors, links = check_links(root)
    methods, method_errors = parse_live_methods(root)
    backlog_errors, open_items = check_backlog(root)
    action_errors, actions = check_workflow_action_pins(root)
    errors.extend(method_errors)
    errors.extend(backlog_errors)
    errors.extend(action_errors)
    errors.extend(check_compose_image_pins(root))
    errors.extend(check_agent_defaults(root))
    errors.extend(check_web_asset_allowlist(root))
    errors.extend(check_channel_metadata(root))
    verification_errors, evidence_files = check_verification_layout(root)
    errors.extend(verification_errors)
    errors.extend(check_verification_references(root))
    return errors, {"documents": len(markdown_files(root)), "links": links, "methods": len(methods), "open_items": open_items, "evidence_files": evidence_files, "actions": actions}


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    errors, counts = verify(root)
    if errors:
        for error in errors:
            print(f"ERROR: {error}", file=sys.stderr)
        print(f"Documentation verification failed with {len(errors)} issue(s).", file=sys.stderr)
        return 1
    print(
        "Documentation verification passed: "
        f"{counts['documents']} files, {counts['links']} relative links, "
        f"{counts['methods']} live WS methods, {counts['open_items']} open backlog items, "
        f"{counts['actions']} pinned workflow actions, "
        f"{counts['evidence_files']} organized JSON evidence files."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
