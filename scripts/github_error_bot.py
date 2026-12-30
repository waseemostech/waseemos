#!/usr/bin/env python3
"""Independent GitHub CI error-check bot for WaseemOS.

Reads real GitHub Actions run/job/log data through the REST API, extracts
deduped error signatures, and posts or updates a single diagnostic report on
the associated pull request or on a tracked bot issue. Standard library only.

Usage (normally invoked by .github/workflows/error-bot.yml):
    python scripts/github_error_bot.py --mode auto
    python scripts/github_error_bot.py --mode run --run-id 12345 --dry-run
    python scripts/github_error_bot.py --mode health --repo owner/name

Environment:
    GITHUB_TOKEN      Token with actions:read, issues:write, pull-requests:write
    GITHUB_REPOSITORY owner/name
    GITHUB_EVENT_PATH Path to the Actions event payload
    GITHUB_API_URL    Optional API base (default https://api.github.com)
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from collections import Counter
from pathlib import Path
from typing import Any

MARKER = "<!-- waseemos-error-bot -->"
BOT_LABEL = "bot/ci-error"
MAX_SIGNATURES = 12
MAX_LINE_CHARS = 220
MAX_BODY_CHARS = 6000
LOG_BYTES_LIMIT = 2 * 1024 * 1024
FAILURE_CONCLUSIONS = frozenset({"failure", "cancelled", "timed_out"})

ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
TOKEN_IN_URL_RE = re.compile(r"/bot[0-9]+:[A-Za-z0-9_-]+/", re.IGNORECASE)
BEARER_RE = re.compile(r"(?i)(bearer\s+)[A-Za-z0-9._\-]+")

ERROR_PATTERNS = (
    re.compile(r"^error\[E\d{4}\]"),
    re.compile(r"^error:"),
    re.compile(r"^error\s*:"),
    re.compile(r"\bFAILED\b"),
    re.compile(r"\bpanicked at\b"),
    re.compile(r"\btest result: FAILED\b"),
    re.compile(r"^Traceback \(most recent call last\):"),
    re.compile(r"^\s*AssertionError\b"),
    re.compile(r"^not ok \d+"),
    re.compile(r"^npm ERR!"),
    re.compile(r"\b(?:HIGH|CRITICAL):\s+\d+\s+"),
    re.compile(r"^\s*E\d{3,4}\s+"),
    re.compile(r"^\s*failed to\b"),
    re.compile(r"^##\[error\]"),
)

NOISE_PATTERNS = (
    re.compile(r"^\s*$"),
    re.compile(r"^\s*(?:Warning|warning):\s*unused"),
    re.compile(r"^##\[group\]|^##\[endgroup\]"),
)


def scrub(line: str) -> str:
    """Remove ANSI escapes and credential-like sequences from log text."""
    line = ANSI_RE.sub("", line)
    line = TOKEN_IN_URL_RE.sub("/bot[redacted]/", line)
    line = BEARER_RE.sub(r"\1[redacted]", line)
    line = line.replace("\r", "").rstrip()
    if len(line) > MAX_LINE_CHARS:
        line = line[:MAX_LINE_CHARS] + " ...[truncated]"
    return line


def is_error_line(line: str) -> bool:
    if any(p.search(line) for p in NOISE_PATTERNS):
        return False
    return any(p.search(line) for p in ERROR_PATTERNS)


def signature_of(line: str) -> str:
    """Normalize a line into a dedup key (drop paths, line numbers, durations)."""
    s = re.sub(r"\d+\.\d+s\b", "<time>", line)
    s = re.sub(r"\b\d+\s*ms\b", "<time>", s)
    s = re.sub(r"\b\d+\s*/\s*\d+\b", "<n>/<n>", s)
    s = re.sub(r"[A-Za-z]:[\\/][^\s:]+", "<path>", s)
    s = re.sub(r"(?<![\w.])/+[\w./\-]+:\d+(?::\d+)?", "<path>", s)
    s = re.sub(r"\s+", " ", s).strip()
    return s[:MAX_LINE_CHARS]


def extract_signatures(log_text: str) -> list[dict[str, Any]]:
    """Return deduped error signatures, ordered by frequency then first appearance."""
    counts: Counter[str] = Counter()
    examples: dict[str, str] = {}
    order: dict[str, int] = {}
    for index, raw_line in enumerate(log_text.splitlines()):
        line = scrub(raw_line)
        if not is_error_line(line):
            continue
        key = signature_of(line)
        counts[key] += 1
        if key not in examples:
            examples[key] = line
            order[key] = index
    ranked = sorted(counts, key=lambda k: (-counts[k], order[k]))
    return [
        {"signature": key, "count": counts[key], "example": examples[key]}
        for key in ranked[:MAX_SIGNATURES]
    ]


class GitHubClient:
    """Minimal REST client; override request() in tests to avoid live network."""

    def __init__(self, token: str, api_base: str | None = None) -> None:
        self.token = token
        self.api_base = (api_base or os.environ.get("GITHUB_API_URL") or "https://api.github.com").rstrip("/")

    def request(
        self,
        method: str,
        path: str,
        payload: dict[str, Any] | None = None,
        *,
        raw: bool = False,
    ) -> Any:
        url = path if path.startswith("http://") or path.startswith("https://") else self.api_base + path
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        headers = {
            "Accept": "application/vnd.github+json",
            "Authorization": "Bearer " + self.token,
            "User-Agent": "waseemos-error-bot",
            "X-GitHub-Api-Version": "2022-11-28",
        }
        if data is not None:
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                body = resp.read(LOG_BYTES_LIMIT if raw else None)
                if raw:
                    return body.decode("utf-8", errors="replace")
                if not body:
                    return {}
                return json.loads(body.decode("utf-8"))
        except urllib.error.HTTPError as exc:
            detail = exc.read(500).decode("utf-8", errors="replace")
            raise RuntimeError(f"GitHub API {method} {path} failed: HTTP {exc.code}: {detail[:200]}") from exc
        except urllib.error.URLError as exc:
            raise RuntimeError(f"GitHub API {method} {path} failed: {exc.reason}") from exc


def diagnose_run(client: GitHubClient, repo: str, run_id: int) -> dict[str, Any]:
    run = client.request("GET", f"/repos/{repo}/actions/runs/{run_id}")
    jobs_resp = client.request("GET", f"/repos/{repo}/actions/runs/{run_id}/jobs?per_page=100")
    failed_jobs = [j for j in jobs_resp.get("jobs", []) if j.get("conclusion") in FAILURE_CONCLUSIONS]
    job_reports: list[dict[str, Any]] = []
    all_sigs: Counter[str] = Counter()
    examples: dict[str, str] = {}

    for job in failed_jobs:
        job_id = job["id"]
        try:
            log = client.request("GET", f"/repos/{repo}/actions/jobs/{job_id}/logs", raw=True)
        except RuntimeError as exc:
            job_reports.append({"name": job.get("name"), "html_url": job.get("html_url"), "log_error": str(exc)})
            continue
        sigs = extract_signatures(log)
        for sig in sigs:
            all_sigs[sig["signature"]] += sig["count"]
            examples.setdefault(sig["signature"], sig["example"])
        job_reports.append(
            {
                "name": job.get("name"),
                "conclusion": job.get("conclusion"),
                "html_url": job.get("html_url"),
                "signatures": sigs,
            }
        )

    ranked = sorted(all_sigs, key=lambda k: (-all_sigs[k], k))[:MAX_SIGNATURES]
    return {
        "run_id": run_id,
        "run_url": run.get("html_url"),
        "workflow": run.get("name"),
        "head_sha": run.get("head_sha"),
        "head_branch": run.get("head_branch"),
        "conclusion": run.get("conclusion"),
        "pull_requests": [pr.get("number") for pr in run.get("pull_requests", []) if pr.get("number")],
        "jobs": job_reports,
        "signatures": [
            {"signature": k, "count": all_sigs[k], "example": examples[k]}
            for k in ranked
        ],
    }


def render_report(report: dict[str, Any]) -> str:
    lines = [
        MARKER,
        "## WaseemOS CI error diagnosis",
        "",
        f"- Workflow: **{report.get('workflow') or 'unknown'}**",
        f"- Run: [{report.get('run_id')}]({report.get('run_url') or '#'}) (conclusion: `{report.get('conclusion')}`)",
        f"- Commit: `{str(report.get('head_sha') or '')[:12]}` on `{report.get('head_branch') or 'unknown'}`",
        "",
        "### Failed jobs",
    ]
    for job in report.get("jobs", []):
        suffix = f" — log unavailable: `{job['log_error']}`" if job.get("log_error") else ""
        lines.append(f"- [{job.get('name')}]({job.get('html_url') or '#'}) (`{job.get('conclusion', 'unknown')}`){suffix}")
    lines += ["", "### Deduplicated error signatures"]
    sigs = report.get("signatures", [])
    if not sigs:
        lines.append("_No matching error signature found in available logs; inspect the job links above._")
    else:
        for sig in sigs:
            lines.append(f"- `{sig['signature']}` (x{sig['count']})")
            lines.append(f"  - Example: `{sig['example']}`")
    lines += [
        "",
        "This report is generated from real GitHub Actions logs by `scripts/github_error_bot.py`. "
        "Trigger a re-check with `/check-errors` in a comment.",
    ]
    body = "\n".join(lines)
    return body[:MAX_BODY_CHARS] + "\n...[truncated]" if len(body) > MAX_BODY_CHARS else body


def find_bot_comment(client: GitHubClient, repo: str, issue_number: int) -> dict[str, Any] | None:
    comments = client.request("GET", f"/repos/{repo}/issues/{issue_number}/comments?per_page=100")
    if isinstance(comments, list):
        for comment in comments:
            if MARKER in comment.get("body", ""):
                return comment
    return None


def upsert_issue_comment(client: GitHubClient, repo: str, issue_number: int, body: str) -> str:
    existing = find_bot_comment(client, repo, issue_number)
    if existing:
        client.request("PATCH", f"/repos/{repo}/issues/comments/{existing['id']}", {"body": body})
        return "updated"
    client.request("POST", f"/repos/{repo}/issues/{issue_number}/comments", {"body": body})
    return "created"


def find_or_create_tracking_issue(client: GitHubClient, repo: str, title: str, body: str) -> int:
    issues = client.request(
        "GET",
        f"/repos/{repo}/issues?state=open&labels={urllib.parse.quote(BOT_LABEL, safe='')}&per_page=100",
    )
    if isinstance(issues, list):
        for issue in issues:
            if MARKER in issue.get("body", ""):
                return int(issue["number"])
    created = client.request(
        "POST",
        f"/repos/{repo}/issues",
        {"title": title, "body": body, "labels": [BOT_LABEL, "ci"]},
    )
    return int(created["number"])


def find_latest_failed_run(client: GitHubClient, repo: str) -> dict[str, Any] | None:
    data = client.request("GET", f"/repos/{repo}/actions/runs?per_page=30")
    for run in data.get("workflow_runs", []):
        if run.get("conclusion") in FAILURE_CONCLUSIONS:
            return run
    return None


def load_event(path: str | None) -> dict[str, Any]:
    if not path:
        return {}
    file_path = Path(path)
    if not file_path.is_file():
        return {}
    try:
        return json.loads(file_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def run_bot(args: argparse.Namespace, client: GitHubClient, repo: str) -> dict[str, Any]:
    event = load_event(args.event_path)
    mode = args.mode
    if mode == "auto":
        event_name = os.environ.get("GITHUB_EVENT_NAME", "")
        if (event_name == "issue_comment" or not event_name) and "comment" in event:
            mode = "issue"
        elif (event_name == "workflow_run" or not event_name) and "workflow_run" in event:
            mode = "run"
        else:
            mode = "health"

    if mode == "run":
        run_id = args.run_id or int(event.get("workflow_run", {}).get("id") or 0)
        if not run_id:
            latest = find_latest_failed_run(client, repo)
            run_id = int(latest["id"]) if latest else 0
        if not run_id:
            return {"mode": mode, "action": "no_failed_run"}
        report = diagnose_run(client, repo, run_id)
        body = render_report(report)
        if args.dry_run:
            return {"mode": mode, "action": "dry_run", "report": report, "body": body}
        pr_numbers = report.get("pull_requests") or []
        if pr_numbers:
            action = upsert_issue_comment(client, repo, int(pr_numbers[0]), body)
            return {"mode": mode, "action": "pr_comment_" + action, "run_id": run_id}
        issue_number = find_or_create_tracking_issue(
            client, repo, f"[CI] Error diagnosis — {report.get('workflow') or 'Workflow'}", body
        )
        return {"mode": mode, "action": "tracking_issue", "issue": issue_number, "run_id": run_id}

    if mode == "issue":
        issue_number = args.issue or int(event.get("issue", {}).get("number") or 0)
        body_text = event.get("comment", {}).get("body", "")
        if not issue_number or "/check-errors" not in body_text:
            return {"mode": mode, "action": "ignored"}
        latest = find_latest_failed_run(client, repo)
        if not latest:
            result = upsert_issue_comment(
                client, repo, issue_number, f"{MARKER}\nNo failed workflow runs found in the latest 30 runs."
            )
            return {"mode": mode, "action": "healthy_" + result}
        report = diagnose_run(client, repo, int(latest["id"]))
        body = render_report(report)
        if args.dry_run:
            return {"mode": mode, "action": "dry_run", "report": report, "body": body}
        action = upsert_issue_comment(client, repo, issue_number, body)
        return {"mode": mode, "action": "issue_comment_" + action, "run_id": report["run_id"]}

    # health mode: periodic or manual check of recent runs
    latest = find_latest_failed_run(client, repo)
    if not latest:
        return {"mode": "health", "action": "no_recent_failures"}
    report = diagnose_run(client, repo, int(latest["id"]))
    body = render_report(report)
    if args.dry_run:
        return {"mode": "health", "action": "dry_run", "report": report, "body": body}
    issue_number = find_or_create_tracking_issue(
        client, repo, f"[CI] Error diagnosis — {report.get('workflow') or 'Workflow'}", body
    )
    return {"mode": "health", "action": "tracking_issue", "issue": issue_number, "run_id": report["run_id"]}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="WaseemOS independent GitHub CI error-check bot")
    parser.add_argument("--mode", choices=("auto", "run", "issue", "health"), default="auto")
    parser.add_argument("--run-id", type=int)
    parser.add_argument("--issue", type=int)
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    parser.add_argument("--event-path", default=os.environ.get("GITHUB_EVENT_PATH"))
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)

    if not args.repo or "/" not in args.repo:
        print("ERROR: --repo or GITHUB_REPOSITORY must be set to owner/name", file=sys.stderr)
        return 2
    token = os.environ.get("GITHUB_TOKEN", "")
    if not token and not args.dry_run:
        print("ERROR: GITHUB_TOKEN is required", file=sys.stderr)
        return 2

    try:
        client = GitHubClient(token)
        result = run_bot(args, client, args.repo)
    except RuntimeError as exc:
        print("ERROR: " + scrub(str(exc)), file=sys.stderr)
        return 1
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
