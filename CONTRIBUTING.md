# Contributing

Issues and pull requests are welcome. Open an issue before a large change, branch from the open `release/*` branch (or from `main` if none is open and it is not a hotfix), and open the PR against that branch.
Contributions are licensed under the project's AGPL-3.0; no CLA or sign-off is needed.

Quick start for contributors:
```sh
just setup && just db-up && just migrate
just dev-api   # backend :8088
just dev-ui    # frontend :5173
just check     # the full gate, run in review
```
Prerequisites: Rust, Node 24 + pnpm, Docker, `just`, `sqlx-cli`, `cargo-deny`, `cargo-audit`, `gitleaks`. Minimum for a PR: `just fmt lint test` (backend) and `pnpm check` (frontend).
Dev admin (after `read -rsp 'Password: ' PW`): `printf '%s\n' "$PW" | just dev-admin you@example.com`.
Details (prerequisites, code layout, rules): `docs/book/src/contributing.md`.
Vulnerabilities: do not open public issues; use GitHub's **Security, Report a vulnerability**.
