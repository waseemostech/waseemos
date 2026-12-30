"""Unit tests for scripts/github_error_bot.py.

All HTTP responses here are MOCK fixtures for deterministic offline testing;
the production script talks only to the real GitHub REST API.
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import github_error_bot as bot  # noqa: E402


class MockGitHubClient(bot.GitHubClient):
    """MOCK REST client used only by unit tests."""

    def __init__(self, responses: dict[str, object]) -> None:
        super().__init__("MOCK-TOKEN")
        self.responses = responses
        self.calls: list[tuple[str, str, object]] = []

    def request(self, method: str, path: str, payload: dict | None = None, *, raw: bool = False):
        self.calls.append((method, path, payload))
        key = f"{method} {path}"
        if key not in self.responses:
            raise AssertionError(f"unexpected MOCK request: {key}")
        return self.responses[key]


class SignatureTests(unittest.TestCase):
    def test_extracts_dedupes_and_scrubs(self):
        log = "\n".join(
            [
                "2026-12-31T00:00:00Z ##[group]Run cargo test",
                "error[E0308]: mismatched types",
                " --> crates/foo/src/lib.rs:12:5",
                "error[E0308]: mismatched types",
                "test core::fails ... FAILED",
                "test result: FAILED. 0 passed; 1 failed",
                "error: reqwest failed: https://api.telegram.org/bot123456:SECRET/getMe",
                "warning: unused variable: `x`",
                "",
            ]
        )
        sigs = bot.extract_signatures(log)
        keys = [s["signature"] for s in sigs]
        self.assertIn("error[E0308]: mismatched types", keys)
        self.assertTrue(any("test result: FAILED." in k for k in keys))
        self.assertTrue(any("/bot[redacted]/" in s["example"] for s in sigs))
        self.assertFalse(any("unused variable" in k for k in keys))
        e0308 = next(s for s in sigs if s["signature"] == "error[E0308]: mismatched types")
        self.assertEqual(e0308["count"], 2)

    def test_is_error_line_filters_noise(self):
        self.assertFalse(bot.is_error_line("##[group]step"))
        self.assertFalse(bot.is_error_line("warning: unused import: `foo`"))
        self.assertTrue(bot.is_error_line("error: failed to run build"))
        self.assertTrue(bot.is_error_line("thread 'main' panicked at src/lib.rs:1:1"))

    def test_scrub_bounds_line(self):
        self.assertEqual(bot.scrub("a" * 400), "a" * bot.MAX_LINE_CHARS + " ...[truncated]")
        self.assertIn("[redacted]", bot.scrub("Authorization: Bearer abc.def-123"))


class ReportTests(unittest.TestCase):
    def test_render_report_contains_marker_and_signatures(self):
        report = {
            "run_id": 42,
            "run_url": "https://github.com/owner/repo/actions/runs/42",
            "workflow": "Rust quality",
            "head_sha": "abc1234567890",
            "head_branch": "main",
            "conclusion": "failure",
            "jobs": [{"name": "Workspace (linux)", "conclusion": "failure", "html_url": "https://example.invalid/job"}],
            "signatures": [{"signature": "error: boom", "count": 1, "example": "error: boom"}],
        }
        body = bot.render_report(report)
        self.assertIn(bot.MARKER, body)
        self.assertIn("Rust quality", body)
        self.assertIn("error: boom", body)
        self.assertIn("Workspace (linux)", body)

    def test_diagnose_run_aggregates_real_job_logs(self):
        client = MockGitHubClient(
            {
                "GET /repos/owner/repo/actions/runs/7": {
                    "id": 7,
                    "name": "Rust quality",
                    "html_url": "https://github.com/owner/repo/actions/runs/7",
                    "head_sha": "deadbeef",
                    "head_branch": "main",
                    "conclusion": "failure",
                    "pull_requests": [{"number": 3}],
                },
                "GET /repos/owner/repo/actions/runs/7/jobs?per_page=100": {
                    "jobs": [
                        {"id": 10, "name": "unit", "conclusion": "failure", "html_url": "https://example.invalid/10"},
                        {"id": 11, "name": "lint", "conclusion": "success", "html_url": "https://example.invalid/11"},
                    ]
                },
                "GET /repos/owner/repo/actions/jobs/10/logs": "error: compile failed\nerror: compile failed\n",
            }
        )
        report = bot.diagnose_run(client, "owner/repo", 7)
        self.assertEqual(report["pull_requests"], [3])
        self.assertEqual(len(report["jobs"]), 1)
        self.assertEqual(report["signatures"][0]["count"], 2)


class BotActionsTests(unittest.TestCase):
    def make_args(self, **overrides):
        defaults = dict(mode="auto", run_id=None, issue=None, repo="owner/repo",
                        event_path=None, dry_run=False)
        defaults.update(overrides)
        return argparse.Namespace(**defaults)

    def test_issue_comment_requires_command(self):
        client = MockGitHubClient({})
        with tempfile.TemporaryDirectory() as tmp:
            event = Path(tmp) / "event.json"
            event.write_text(json.dumps({"issue": {"number": 9}, "comment": {"body": "hello"}}), encoding="utf-8")
            result = bot.run_bot(self.make_args(event_path=str(event)), client, "owner/repo")
        self.assertEqual(result["action"], "ignored")
        self.assertEqual(client.calls, [])

    def test_issue_comment_updates_existing_bot_comment(self):
        client = MockGitHubClient(
            {
                "GET /repos/owner/repo/actions/runs?per_page=30": {
                    "workflow_runs": [
                        {"id": 77, "conclusion": "failure", "name": "Rust quality",
                         "html_url": "https://github.com/owner/repo/actions/runs/77"}
                    ]
                },
                "GET /repos/owner/repo/actions/runs/77": {
                    "id": 77, "name": "Rust quality", "html_url": "https://github.com/owner/repo/actions/runs/77",
                    "head_sha": "abc", "head_branch": "main", "conclusion": "failure", "pull_requests": []
                },
                "GET /repos/owner/repo/actions/runs/77/jobs?per_page=100": {
                    "jobs": [{"id": 1, "name": "test", "conclusion": "failure", "html_url": "https://example.invalid"}]
                },
                "GET /repos/owner/repo/actions/jobs/1/logs": "test result: FAILED. 0 passed; 1 failed\n",
                "GET /repos/owner/repo/issues/9/comments?per_page=100": [
                    {"id": 555, "body": bot.MARKER + "\nold report"}
                ],
                "PATCH /repos/owner/repo/issues/comments/555": {},
            }
        )
        with tempfile.TemporaryDirectory() as tmp:
            event = Path(tmp) / "event.json"
            event.write_text(json.dumps({"issue": {"number": 9}, "comment": {"body": "/check-errors"}}), encoding="utf-8")
            result = bot.run_bot(self.make_args(event_path=str(event)), client, "owner/repo")
        self.assertEqual(result["action"], "issue_comment_updated")
        patched = [c for c in client.calls if c[0] == "PATCH"]
        self.assertEqual(len(patched), 1)
        self.assertIn("test result: FAILED", patched[0][2]["body"])

    def test_tracking_issue_reused_not_duplicated(self):
        client = MockGitHubClient(
            {
                "GET /repos/owner/repo/actions/runs?per_page=30": {
                    "workflow_runs": [
                        {"id": 88, "conclusion": "failure", "name": "Rust quality",
                         "html_url": "https://github.com/owner/repo/actions/runs/88"}
                    ]
                },
                "GET /repos/owner/repo/actions/runs/88": {
                    "id": 88, "name": "Rust quality", "html_url": "https://github.com/owner/repo/actions/runs/88",
                    "head_sha": "abc", "head_branch": "main", "conclusion": "failure", "pull_requests": []
                },
                "GET /repos/owner/repo/actions/runs/88/jobs?per_page=100": {"jobs": []},
                "GET /repos/owner/repo/issues?state=open&labels=bot%2Fci-error&per_page=100": [
                    {"number": 12, "body": bot.MARKER + "\nexisting"}
                ],
                "PATCH /repos/owner/repo/issues/12": {},
            }
        )
        result = bot.run_bot(self.make_args(mode="health"), client, "owner/repo")
        self.assertEqual(result["action"], "tracking_issue")
        self.assertEqual(result["issue"], 12)


if __name__ == "__main__":
    unittest.main()
