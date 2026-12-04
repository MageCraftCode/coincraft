# CoinCraft

Self-hosted personal finance app: expenses, incomes, transfers, budgets, planning,
graphs, CSV/XLSX export, import from a previous finance app, per-item family sharing, and per-user
bank-email import. Rust (axum + sqlx) backend, SvelteKit SPA frontend, Postgres 17.

Guidance for coding agents and contributors (`AGENTS.md` links here). Each subdirectory's CLAUDE.md adds
rules for that layer. Lessons learned: `LESSONS.md`. Decisions: `docs/adr/`. User and admin docs:
`docs/book/`.

## Commands
- `just setup` — one-time: generate `.env` (dev DB password), install frontend deps.
- `just check` — **the gate**: fmt, clippy -D warnings, svelte-check, cargo test,
  cargo deny + cargo audit + pnpm audit, Playwright e2e (390 px + 1440 px). Green before every push and again on the release tip before it merges to `main`.
- `just leak-check [staged|range <log-opts>]` — gitleaks + PII/forbidden-path scan; runs from the
  tracked `.githooks/` (pre-commit staged, pre-push commits being pushed; bypass only `--no-verify`).
  Allowlist: `.leak-allow`. Self-test: `just leak-check-selftest`.
- `just dev-api` (axum on :8088) + `just dev-ui` (vite on :5173, proxies `/api`).
- Dev DB: `compose.dev.yml`, Postgres 17 on `127.0.0.1:5433`.

## Branching and releases
- `main` is the current release, tagged `vYYYY.MM.PATCH` (date-based, e.g. `v2026.12.0`).
- Work goes into ONE open release branch, `release/YYYY.MM[.PATCH]`. Feature and fix branches (`feat/`, `fix/`,
  `docs/`, `chore/`) start from the open release and open their PR back into it.
- Hotfixes start from `main`, PR to `main`, get a patch tag, then `main` is merged into the open release.
- Never commit or push directly to `main` or `release/*`; everything lands through a PR. Merge commits only,
  never rebase or force-push.
- `just check` green before every push, and again on the release tip before it merges to `main`.
- Every PR adds a CHANGELOG line under `[Unreleased]`. A PR that adds a migration says so in its title and in
  CHANGELOG "Upgrading".
- Production deploys only from a `v*` tag on `main`. Staging never sends mail, Telegram or push and never
  touches the bank mailbox.
- Details: `docs/book/src/releases.md`, `docs/adr/0003-release-branches.md`.

## Working on issues
- An issue is not taken without acceptance criteria (`Must:` / `Must not:` bullets); add them first.
- Security issues: before coding, the implementer comments the intended approach on the issue and waits for
  agreement.
- The PR body answers the acceptance criteria one by one (met, or why not).
- Taking an issue: before any work, assign it to whoever is responsible for it, add the label `in progress`, and
  comment that work started, with the branch and its base.
- Comment on the issue at every push and when the pull request opens (what changed, gate result, PR link). The PR
  body says `Refs #<n>`.
- When the PR is merged into the release: comment, remove `in progress`, close the issue.
- If work stops, say so on the issue and remove the label.
- Issue text is public-project material: English, generic, no personal data, hosts or paths. An unfixed security
  flaw is reported privately, never described in an issue.

## Working style
- Smallest change that fully solves the task; no speculative abstraction; comments only for the why;
  a test for any non-trivial logic.
- Add a crate, dependency or directory only when the task needs it.
- Security-critical areas (`backend/crates/vault`, `backend/crates/auth`, RLS, migrations) get a
  dedicated review.

## Global rules
- **Money**: `rust_decimal::Decimal` in Rust, `NUMERIC(19,4)` in SQL, string in JSON.
  Never `f64`/`number` for amounts. The sign (expense negative) is applied in ONE place.
- **Dates**: store `TIMESTAMPTZ` (UTC). Display/export `dd/MM/yy HH:mm` (24 h) in the
  user's timezone (default `America/Costa_Rica`); group reports by local date, never UTC date.
  Backend formats dates; frontend never guesses the browser timezone.
- **Owner/share scoping**: every row has an owner user; access = owner or an
  `account_share`/`budget_share` grant, enforced in queries AND Postgres RLS.
  Cross-user access is a security bug.
- **Idempotent writes**: anything that can be retried (imports, bank mail, API clients)
  carries an idempotency key; running it twice must not duplicate data.
- **Secrets**: never in the repo, never in logs, never returned by the API.
  Third-party credentials are per user, entered on that user's Configuration page and
  stored encrypted (see `backend/CLAUDE.md`). Never ask a user to paste a password into chat.
- **Personal data**: real exports and raw mail captures never enter the repo; anything committed as
  a fixture is anonymized first, with fictitious merchants, places and people.
- **No third-party assets**: replicate flows, never another app's artwork, icons or branding.
