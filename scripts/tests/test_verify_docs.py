from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "verify-docs.py"
SPEC = importlib.util.spec_from_file_location("verify_docs", SCRIPT)
assert SPEC and SPEC.loader
verify_docs = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(verify_docs)


class VerifyDocsTests(unittest.TestCase):
    def test_relative_links_detect_missing_targets_and_allow_real_files(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "docs").mkdir()
            (root / "README.md").write_text(
                "[present](docs/guide.md) [missing](docs/missing.md)\n", encoding="utf-8"
            )
            (root / "ARCHITECTURE.md").write_text("No links.\n", encoding="utf-8")
            (root / "WORK.md").write_text("No links.\n", encoding="utf-8")
            (root / "docs/guide.md").write_text("Guide.\n", encoding="utf-8")

            errors, count = verify_docs.check_links(root)

        self.assertEqual(count, 2)
        self.assertEqual(len(errors), 1)
        self.assertIn("docs/missing.md", errors[0])

    def test_live_method_docs_must_match_protocol_source_exactly(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            protocol = root / "crates/waseemos-gateway/src"
            protocol.mkdir(parents=True)
            (protocol / "protocol.rs").write_text(
                'pub const LIVE_METHODS: &[&str] = &["connect", "health"];\n',
                encoding="utf-8",
            )
            (root / "README.md").write_text(
                "<!-- live-ws-methods:start -->\n`connect`, `old.method`\n"
                "<!-- live-ws-methods:end -->\n",
                encoding="utf-8",
            )

            methods, errors = verify_docs.parse_live_methods(root)

        self.assertEqual(methods, ["connect", "health"])
        self.assertTrue(any("health" in error for error in errors))
        self.assertTrue(any("old.method" in error for error in errors))

    def test_links_cannot_escape_repository_root(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "README.md").write_text("[escape](../outside.md)\n", encoding="utf-8")
            (root / "ARCHITECTURE.md").write_text("No links.\n", encoding="utf-8")
            (root / "WORK.md").write_text("No links.\n", encoding="utf-8")

            errors, _ = verify_docs.check_links(root)

        self.assertEqual(len(errors), 1)
        self.assertIn("escapes repository", errors[0])

    def test_external_compose_images_require_registry_digests(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "compose.yaml").write_text(
                "services:\n  gateway:\n    image: waseemos-rust:local\n",
                encoding="utf-8",
            )
            overlay = root / "compose.ollama.yaml"
            overlay.write_text(
                "services:\n  ollama:\n    image: ollama/ollama:latest\n",
                encoding="utf-8",
            )
            self.assertEqual(
                verify_docs.check_compose_image_pins(root),
                ["compose.ollama.yaml:3: external image must be pinned by digest"],
            )
            overlay.write_text(
                "services:\n  ollama:\n    image: ollama/ollama:0.40.5@sha256:"
                + "a" * 64
                + "\n",
                encoding="utf-8",
            )
            self.assertEqual(verify_docs.check_compose_image_pins(root), [])

    def test_agent_defaults_must_match_schema(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            schema = root / "crates/waseemos-config/src"
            schema.mkdir(parents=True)
            (schema / "schema.rs").write_text(
                'impl Default for AgentConfig {\n'
                ' access: AgentAccess::Full,\n coding_mode: true,\n max_rounds: 64,\n'
                ' context_tokens: 32768,\n response_timeout_secs: 300,\n max_tokens: 8192,\n'
                ' model: "example/model".to_string(),\n thinking: None,\n'
                ' exec_approval_required: false,\n}\n',
                encoding="utf-8",
            )
            readme = root / "README.md"
            readme.write_text(
                '`AgentConfig` defaults: `access: "full"`, `coding_mode: true`, '
                '`max_rounds: 64`, `context_tokens: 32768`, '
                '`response_timeout_secs: 300`, `max_tokens: 8192`, '
                '`model: "example/model"`, `thinking: null`, '
                '`exec_approval_required: false`\n',
                encoding="utf-8",
            )
            self.assertEqual(verify_docs.check_agent_defaults(root), [])
            readme.write_text(readme.read_text(encoding="utf-8").replace("max_rounds: 64", "max_rounds: 32"), encoding="utf-8")
            self.assertTrue(any("max_rounds" in error for error in verify_docs.check_agent_defaults(root)))

    def test_web_asset_count_must_match_allowlist_and_documentation(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "crates/waseemos-web/src"
            source.mkdir(parents=True)
            (source / "assets.rs").write_text(
                '"index.html" => ("text/html", bytes),\n'
                '"app.js" => ("application/javascript", bytes),\n',
                encoding="utf-8",
            )
            (root / "README.md").write_text(
                "serves a fixed **3-file** allowlist and the 3-asset allowlist\n",
                encoding="utf-8",
            )
            (root / "ARCHITECTURE.md").write_text("3-entry allowlist\n", encoding="utf-8")

            errors = verify_docs.check_web_asset_allowlist(root)
            self.assertEqual(len(errors), 3)
            self.assertTrue(all("source has 2" in error for error in errors))
            (root / "README.md").write_text(
                "serves a fixed **2-file** allowlist and the 2-asset allowlist\n",
                encoding="utf-8",
            )
            (root / "ARCHITECTURE.md").write_text("2-entry allowlist\n", encoding="utf-8")
            self.assertEqual(verify_docs.check_web_asset_allowlist(root), [])

    def test_channel_wire_names_and_adapter_docs_match_source(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "crates/waseemos-types/src"
            source.mkdir(parents=True)
            (source / "channel.rs").write_text(
                'pub fn as_str(&self) -> &\'static str { match self {\n'
                'Self::Telegram => "telegram", Self::Slack => "slack",\n} }\n'
                'pub const ADAPTER_CHANNELS: [ChannelKind; 1] = [Self::Telegram];\n',
                encoding="utf-8",
            )
            readme = root / "README.md"
            readme.write_text(
                'ChannelKind has `"telegram"`, `"slack"`.\n'
                '| **1 adapters wired into gateway** | `telegram`. Started when enabled |\n',
                encoding="utf-8",
            )
            self.assertEqual(verify_docs.check_channel_metadata(root), [])
            readme.write_text(
                'ChannelKind has `"telegram"`, `"slack"`.\n'
                '| **1 adapters wired into gateway** | `slack`. Started when enabled |\n',
                encoding="utf-8",
            )
            errors = verify_docs.check_channel_metadata(root)
            self.assertTrue(any("adapter drift" in error for error in errors))

    def test_verification_json_must_live_in_folder_and_parse(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            folder = root / "verification"
            folder.mkdir()
            (folder / "proof.json").write_text('{"status":"ok"}\n', encoding="utf-8")

            errors, count = verify_docs.check_verification_layout(root)
            self.assertEqual(errors, [])
            self.assertEqual(count, 1)

            (folder / "bom-proof.json").write_text('{"ok":true}\n', encoding="utf-8-sig")
            (root / "verification-old.json").write_text('{}\n', encoding="utf-8")
            (folder / "broken.json").write_text('{broken\n', encoding="utf-8")
            errors, count = verify_docs.check_verification_layout(root)
            self.assertEqual(count, 3)
            self.assertTrue(any("verification-old.json" in error for error in errors))
            self.assertTrue(any("broken.json" in error for error in errors))

    def test_workflow_actions_must_be_pinned_to_commit_shas(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            workflows = root / ".github/workflows"
            workflows.mkdir(parents=True)
            workflow = workflows / "ci.yml"
            workflow.write_text(
                "jobs:\n  test:\n    steps:\n"
                "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n"
                "      - uses: ./local-action\n"
                "      - uses: docker://alpine:3.20\n",
                encoding="utf-8",
            )
            errors, count = verify_docs.check_workflow_action_pins(root)
            self.assertEqual(errors, [])
            self.assertEqual(count, 1)

            workflow.write_text(
                "jobs:\n  test:\n    steps:\n"
                "      - uses: actions/checkout@v4\n"
                "      - uses: actions/setup-python@6d4fd22b20465ccc0f7354476588e8df7c9ca0e0\n",
                encoding="utf-8",
            )
            errors, count = verify_docs.check_workflow_action_pins(root)
            self.assertEqual(count, 2)
            self.assertEqual(len(errors), 2)
            self.assertTrue(any("actions/checkout@v4" in error for error in errors))
            self.assertTrue(any("setup-python" in error for error in errors))

    def test_verification_references_must_resolve_after_move(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "docs").mkdir()
            (root / "verification").mkdir()
            for name in ("README.md", "ARCHITECTURE.md", "WORK.md"):
                (root / name).write_text("No evidence refs.\n", encoding="utf-8")
            (root / "docs/guide.md").write_text(
                "`verification/missing-proof.json`\n", encoding="utf-8"
            )
            (root / "verification/real-proof.json").write_text("{}\n", encoding="utf-8")
            (root / "README.md").write_text(
                "[proof](verification/real-proof.json)\n", encoding="utf-8"
            )

            errors = verify_docs.check_verification_references(root)

        self.assertEqual(len(errors), 1)
        self.assertIn("verification/missing-proof.json", errors[0])


if __name__ == "__main__":
    unittest.main()
