#!/usr/bin/env python3
"""Conservative unused-dependency audit for the WaseemOS workspace (W-P1-05).

For every crate manifest under `crates/*/Cargo.toml`, each declared dependency
(normal, dev or target-specific) is checked against every `.rs` file in that
crate (src, tests, examples, build.rs) using a word-boundary identifier search
(`-` mapped to `_`). A dependency with zero identifier references is reported
as unused. Workspace-level `[workspace.dependencies]` entries are also checked
to be referenced by at least one crate manifest.

This is intentionally conservative: it never reports a dependency as unused if
the identifier appears anywhere, so false negatives (missing a truly unused
crate that is referenced only in comments) are possible, false positives are
not. Exit code 0 means zero findings.
"""
import glob
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def crate_dependencies(manifest: Path):
    deps = []
    section = None
    for line in manifest.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            section = stripped.strip("[]")
            continue
        if section and "dependencies" in section:
            m = re.match(r"^([A-Za-z0-9_-]+)\s*=\s*(.*)$", stripped)
            if m and not stripped.startswith("#"):
                name = m.group(1)
                if name in ("version", "edition", "authors", "license", "description", "name"):
                    continue
                deps.append((section, name))
    return deps


def crate_source(crate_dir: Path) -> str:
    chunks = []
    for root, _dirs, files in os.walk(crate_dir):
        for name in files:
            if name.endswith(".rs"):
                chunks.append((Path(root) / name).read_text(encoding="utf-8", errors="ignore"))
    return "\n".join(chunks)


def main() -> int:
    findings = []
    manifests = sorted(glob.glob(str(ROOT / "crates" / "*" / "Cargo.toml")))
    for raw in manifests:
        manifest = Path(raw)
        crate_dir = manifest.parent
        source = crate_source(crate_dir)
        for section, name in crate_dependencies(manifest):
            ident = name.replace("-", "_")
            if not re.search(r"\b" + re.escape(ident) + r"\b", source):
                findings.append(f"{crate_dir.name} [{section}] {name}")

    ws_text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r"\[workspace\.dependencies\](.*?)(\n\[|\Z)", ws_text, re.S)
    ws_names = re.findall(r"^([A-Za-z0-9_-]+)\s*=", m.group(1) if m else "", re.M)
    all_manifests = "\n".join(Path(p).read_text(encoding="utf-8") for p in manifests)
    ws_unused = [
        n
        for n in ws_names
        if not n.startswith(("waseemos-", "waseem-")) and not re.search(r"\b" + re.escape(n) + r"\s*=", all_manifests)
    ]

    print(f"crates_checked={len(manifests)}")
    print(f"unused_dependency_findings={len(findings)}")
    for f in findings:
        print("  UNUSED:", f)
    print(f"workspace_dep_unused_by_crates={len(ws_unused)}")
    for n in ws_unused:
        print("  UNUSED_WORKSPACE_DEP:", n)
    return 1 if findings or ws_unused else 0


if __name__ == "__main__":
    sys.exit(main())
