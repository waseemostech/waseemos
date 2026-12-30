# CI error-check bot

WaseemOS includes an independent GitHub error-check bot in
[`scripts/github_error_bot.py`](../scripts/github_error_bot.py), wired through
[`.github/workflows/error-bot.yml`](../.github/workflows/error-bot.yml). It reads
real GitHub Actions run/job/log data through the REST API and posts one
deduplicated diagnostic report instead of leaving you to open raw CI logs.

## What it does

1. Finds failed, cancelled or timed-out workflow runs (or uses the exact run
   from a `workflow_run` event).
2. Fetches logs for every failed job via the Actions API.
3. Extracts real error lines (Rust `error[E####]`, `error:`, `FAILED`,
   `panicked at`, Python tracebacks, Node assertion failures, `npm ERR!`,
   HIGH/CRITICAL vulnerability lines) and deduplicates them into signatures
   with occurrence counts.
4. Strips ANSI escapes and credential-like sequences (`/bot<token>/`,
   `Bearer <token>`) before any comment is written.
5. Posts or **updates** a single report: on the associated PR when the run has
   one, otherwise on a tracked issue labelled `bot/ci-error`.

## Triggers

| Event | Condition | Result |
| --- | --- | --- |
| `workflow_run` (`completed`) | `Rust quality`, `Container and security` or `Secret protection` ends in `failure`, `cancelled` or `timed_out` | Diagnoses that exact run and reports to its PR or tracking issue |
| `issue_comment` (`created`) | Comment contains `/check-errors` | Diagnoses the latest failed run and updates that issue/PR thread |
| `schedule` | Every 6 hours | Checks the 30 most recent runs; updates the tracking issue if a failure exists |
| `workflow_dispatch` | Manual | Runs with selected mode (`auto`, `run`, `issue`, `health`) |

The workflow uses `contents: read`, `actions: read`, `issues: write` and
`pull-requests: write` only. Reports carry an HTML marker so repeat runs edit
the existing comment instead of spamming new ones.

## Local dry-run

Requires a token with `actions: read` (and write scopes only when posting):

```bash
export GITHUB_TOKEN=...
python scripts/github_error_bot.py --mode health --repo owner/name --dry-run
python scripts/github_error_bot.py --mode run --run-id 12345 --repo owner/name --dry-run
```

`--dry-run` prints the structured diagnosis JSON and report body without
creating comments or issues. Unit tests use an explicitly labelled `MOCK` HTTP
client and run offline:

```bash
python -m unittest discover -s scripts/tests -v
```

## Limitations

- GitHub deletes old job log blobs; expired logs are reported as
  `log unavailable` rather than guessed.
- Error signature extraction matches known compiler/test/linter patterns;
  unmatched failures still list the failed job links for manual inspection.
- The bot diagnoses CI errors; it does not modify code or push fixes.
