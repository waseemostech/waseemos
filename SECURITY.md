# Security Policy

## Supported versions

Security updates apply to the current `main` branch only. There are no frozen release branches.

## Reporting a vulnerability

**Do not open a public issue or pull request for a security vulnerability.**

Report privately through GitHub's **Report a vulnerability** flow (`Security` → `Advisories` → `Report a vulnerability`) on this repository. Include:

- Affected component, file and commit SHA
- Reproduction steps or a minimal proof of concept
- Impact and any relevant configuration (never include real API keys, tokens or passwords)

Reports are reviewed against the evidence standard in [WORK.md](WORK.md): a reproducible, recorded result is required before a fix is claimed.

## Scope and boundaries

- The gateway is designed for local, authenticated operator use. Never expose an unauthenticated gateway to an untrusted network.
- Credentials belong in environment variables or local configuration with strict file permissions; they are redacted from config snapshots and error output.
- Public issues are appropriate for reproducible bugs that do not disclose a security weakness.

## License note

This project is proprietary; see [LICENSE](LICENSE). Security reporting does not grant redistribution rights.
