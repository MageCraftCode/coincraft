# Contributing

Issues and pull requests are welcome at https://github.com/MageCraftCode/coincraft. Open an issue before a large change, work on a branch started from the open `release/*` branch (or from `main` if none is open and it is not a hotfix), and send the pull request against that branch. See [Releases](releases.md). By contributing you agree that your work is licensed under the project's AGPL-3.0 (no CLA, no sign-off required). Be respectful: the [Contributor Covenant](https://www.contributor-covenant.org/version/2/1/code_of_conduct/) 2.1 applies to all project spaces.

Minimum to submit a PR: `just fmt`, `just lint` and `just test` for backend changes (`just test` needs the dev database from `just db-up`), `pnpm check` inside `frontend/` for frontend changes. The full `just check` runs in review.

## Dev setup
Prerequisites: Rust stable, recent enough for edition 2024 (use a current stable toolchain; `deploy/Dockerfile` names the version the image builds with), Node 24 with pnpm (`corepack enable`), Docker, `just`,
`sqlx-cli` (`cargo install sqlx-cli --no-default-features --features postgres,rustls`), `cargo-deny`, `cargo-audit`, `gitleaks`, Playwright browsers (`pnpm exec playwright install`), and `mdbook` to build these docs (`mdbook build docs/book`).
```sh
just setup      # .env, .secrets/, git hooks, frontend deps (all gitignored; dev values only)
just db-up      # dev Postgres 17 on 127.0.0.1:5433
just migrate    # applies migrations, sets the app role password
just dev-api    # backend on :8088
just dev-ui     # vite on :5173, proxies /api
```
Create a dev admin (`just` loads `.env`, which the CLI needs for `DATABASE_URL` and the secret paths):
```sh
read -rsp 'Password: ' PW; echo; printf '%s\n' "$PW" | just dev-admin dev@example.com
```

## The gate: `just check`
Runs, in order: `db-up`, `migrate`, `fmt` (cargo fmt --check), `lint` (clippy with `-D warnings`,
regenerates the OpenAPI spec and the TypeScript schema and fails on a diff, svelte-check, sqlx offline
data check), `test` (cargo test, needs the dev DB), `audit` (cargo deny, cargo audit, pnpm audit),
`e2e` (Playwright at 390 px and 1440 px; port 8088 must be free, so stop `just dev-api`).
It uses the dev database; run subsets (`just test`, `just lint`) while iterating. After changing a SQL query, run `just sqlx-prepare` and commit `backend/.sqlx`.

The standard Playwright projects include the PWA suite in Firefox. To opt in to its WebKit project, set `COINCRAFT_E2E_WEBKIT_BASE_URL` to a trusted HTTPS URL before running Playwright. The HTTPS endpoint must route to the same isolated dev/test backend and database used for the test run; never point it at production. HTTPS is required because the app's session cookie is Secure.

## Refreshing the documentation screenshots
The images in `docs/book/src/images` are generated, not hand-made: `just docs-shots` (port 8088 free, dev database up, like `just e2e`) runs `frontend/e2e/docs-shots.e2e.ts`, which seeds fictitious demo users through the API and rewrites every PNG under its existing name. The recipe is `cd frontend && set -a && . ../.env && set +a && DOCS_SHOTS=../docs/book/src/images pnpm exec playwright test e2e/docs-shots.e2e.ts --project=desktop` (the explicit path matters: a bare name also matches directory names). Pass another folder as the argument to write elsewhere. The data is relative to today, so run it between the 8th and three days before the end of a month, and look at the images before committing them: a failing step is named after the image it was producing.

## Code layout
- `backend/crates/api`: axum server, routes, CLI (`coincraft-cli`), notifications, importers.
- `backend/crates/auth` (passwords, tokens), `vault` (envelope encryption), `bank_mail` (IMAP, parsers), `import_ext` (hosted-service client).
- `backend/migrations`: sqlx migrations with `.up.sql`/`.down.sql`; `just migrate` applies them. An applied migration is never edited: `0024_bank_patterns.down.sql` removes the `llm_api_key` secrets but leaves the per-user `anonymize_seed` ones (the code creates them, not the migration); they are harmless, and `DELETE FROM secret WHERE kind = 'anonymize_seed'` clears them after a manual revert.
- `frontend`: SvelteKit SPA; `src/routes` pages, `src/lib` shared code and the generated API client (`src/lib/api`). Translations live in `src/lib/i18n*.ts` (Spanish and English): copy one language block, translate every key, and register the language in the same file.
- `deploy`: Dockerfile, compose, secrets template. `docs/adr`: design decisions (history).

A new bank parser has its own guide: [Adding a bank parser](contributing-banks.md).

## Rules
- Money is `rust_decimal::Decimal` / `NUMERIC(19,4)` / strings in JSON, never floats. Timestamps are UTC `TIMESTAMPTZ`; the backend formats dates.
- Every row has an owner; access is by owner or share, in queries and in RLS. Cross-user access is a security bug.
- Retryable writes carry an idempotency key.
- Test fixtures are anonymized; never commit real financial data, mail captures or secrets. A leak check runs on commit and push (`just leak-check`); if it blocks you, remove the flagged content, or for a false positive add a justified line to `.leak-allow`.
- Small, focused commits; explain the why. A test for non-trivial logic.

## Issues
Use GitHub Issues for bugs and ideas; include the image tag or commit you run (the app shows its version in `/api/health` and in Settings), steps and logs without personal data.

## Reporting a vulnerability
See [Security](security.md#reporting-a-vulnerability). Do not file public issues for vulnerabilities.
