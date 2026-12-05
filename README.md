<p align="center">
  <img src="frontend/static/brand/coincraft.svg" alt="CoinCraft logo" width="96" height="96">
</p>

<h1 align="center">CoinCraft</h1>

<p align="center">Self-hosted personal finance. Your ledger, on your server.</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-blue.svg" alt="License: AGPL-3.0"></a>
  <a href="https://github.com/MageCraftCode/coincraft/actions/workflows/secret-scan.yml"><img src="https://github.com/MageCraftCode/coincraft/actions/workflows/secret-scan.yml/badge.svg" alt="CI"></a>
</p>

<p align="center">
  <a href="#features">Features</a> &middot;
  <a href="#quick-start-development">Quick start</a> &middot;
  <a href="#self-hosting">Self-hosting</a> &middot;
  <a href="#documentation">Docs</a>
</p>

![CoinCraft Overview: balance, daily chart and latest entries](docs/book/src/images/overview.png)

CoinCraft tracks expenses, incomes, transfers, budgets and plans, with per-account sharing for a household. The backend is Rust (axum + sqlx) on PostgreSQL 17 with row-level security, the frontend is a SvelteKit SPA. It can also import bank notification emails, run an optional AI assistant and expose an MCP server for agents.

**Status:** Pre-release (2026.12.1) · single maintainer · built from source ([CHANGELOG](CHANGELOG.md)).

> **Security and data.** CoinCraft stores financial data. Run it only on a server you trust and behind HTTPS. Secrets are Docker secret files, never environment variables or the repository. Back up PostgreSQL regularly: see [Backups](docs/book/src/operations.md#backups).

## Features

- **Ledger**: expenses, incomes and transfers in CRC, USD and EUR with stored exchange rates ([Entries](docs/book/src/user-guide/entries.md), [Foreign currencies](docs/book/src/user-guide/foreign-currency.md)).
- **Sharing**: share an account with a chosen permission, enforced in queries and by row-level security ([Sharing](docs/book/src/user-guide/sharing.md)).
- **Budgets and planning**: budgets, recurring charges, planned entries, 0 % installments ([Budgets](docs/book/src/user-guide/budgets.md), [Planning](docs/book/src/user-guide/planning.md), [Installments](docs/book/src/user-guide/installments.md), [Financial month](docs/book/src/user-guide/financial-month.md)).
- **Graphs**: donut charts by category, daily and monthly totals ([Graphs and export](docs/book/src/user-guide/graphs-export.md)).
- **Bank email import**: read-only IMAP, BAC, Banco Nacional, Davivienda, DAVIbank / Scotiabank and Promerica parsers, review queue ([Bank-mail import](docs/book/src/user-guide/bank-mail.md), [Review](docs/book/src/user-guide/review.md)).
- **Import and export**: import from the previous finance app, export to CSV or XLSX ([Import](docs/book/src/user-guide/import.md)).
- **Notifications**: in-app, email, Web Push and Telegram ([Notifications](docs/book/src/user-guide/notifications.md)).
- **AI assistant and agents**: assistant for new email formats, MCP server, scoped API tokens ([AI assistant](docs/book/src/user-guide/assistant.md), [Agents (MCP)](docs/book/src/user-guide/agents-mcp.md), [API tokens](docs/book/src/user-guide/api-tokens.md)).
- **Security**: Argon2id with pepper, TOTP two-factor, audit log, envelope encryption of credentials ([Security](docs/book/src/security.md), [Two-factor](docs/book/src/user-guide/two-factor.md)).
- **Administration**: manage users, transfer or delete their data, diagnostics ([Administration](docs/book/src/user-guide/admin.md), [Operations](docs/book/src/operations.md)).
- **Interface**: mobile-first installable SPA in English and Spanish, light and dark themes.

## Quick start (development)

Prerequisites: Rust, Node 24 with pnpm, Docker, [just](https://github.com/casey/just), `openssl`, and `sqlx-cli` (see [CONTRIBUTING.md](CONTRIBUTING.md) for the full tool list).

```sh
just setup        # generates .env and .secrets/ (dev values, gitignored), installs frontend deps
just db-up        # Postgres 17 from compose.dev.yml on 127.0.0.1:5433
just migrate      # applies the migrations to the dev database
```

Create your first admin (the password is read from stdin), then run the two dev servers in separate terminals:

```sh
printf '%s\n' "$PW" | just dev-admin you@example.com
just dev-api      # backend on :8088
just dev-ui       # Vite on :5173, proxies /api
```

Open <http://localhost:5173>. Run the full gate (needs port 8088 free, so stop `just dev-api` first) with `just check`.

### Sharing demo data

This utility is pinned to the existing local development HTTPS instance at
<https://coincraft-local.home.arpa>. It requires Python 3 and a reachable instance
with a trusted HTTPS certificate; it is **not** for `localhost:5173` or production.

From the repository root, preview the plan (default dry run; no writes), apply it,
or verify existing demo data without admin credentials:

```sh
python3 scripts/seed-sharing-demo.py
python3 scripts/seed-sharing-demo.py --apply --admin-email you@example.com
python3 scripts/seed-sharing-demo.py --verify
```

Apply prompts for the admin password without displaying it; never put a password
on the command line. The dataset has two ordinary users and one shared account
where B has edit permission. Each user adds two previous-period and two current-
period shared entries (eight total, dated within the last 30 days), plus a private
account with three previous-period and two current-period entries each (18 total).
Both profiles use `America/Costa_Rica` and month start day 1.

State and generated logins are stored in `.hermes/offline-read/sharing-demo/`;
`credentials.txt` is mode `0600`. Open it locally and do not commit it. Same-state
reruns reuse IDs and idempotency keys; there is no cleanup or reset. Dates stay
anchored and age naturally rather than shifting forward. See
[`scripts/seed-sharing-demo.md`](scripts/seed-sharing-demo.md) for details and
file-based inviter credential options.

## Self-hosting

No images are published: build from source, then run [`deploy/compose.yml`](deploy/compose.yml) from a stack directory that holds `.env` and a `secrets/` directory with four files (see [`deploy/secrets.example/`](deploy/secrets.example) and [`.env.example`](.env.example)).

```sh
docker build -f deploy/Dockerfile --build-arg COINCRAFT_COMMIT=$(git describe --always --dirty) -t coincraft:latest .
cd ~/coincraft-stack                  # compose.yml, .env and secrets/ copied here
docker compose up -d db --wait
docker compose run --rm migrate
docker compose up -d app --wait
```

Then create the first admin and put an HTTPS reverse proxy in front. The full guide is [Install](docs/book/src/install.md); every setting is in [Configuration](docs/book/src/configuration.md).

## Documentation

The documentation is an mdBook in `docs/book` (`just docs` builds it; needs `mdbook`).

| Area | Topics |
|---|---|
| Getting started | [Overview](docs/book/src/overview.md), [FAQ](docs/book/src/faq.md), [User guide basics](docs/book/src/user-guide/README.md) |
| Running it | [Install](docs/book/src/install.md), [Configuration](docs/book/src/configuration.md), [Operations and backups](docs/book/src/operations.md), [Security](docs/book/src/security.md), [Changelog](docs/book/src/changelog.md) |
| Ledger | [Accounts, categories, tags](docs/book/src/user-guide/accounts.md), [Entries, transfers, splits](docs/book/src/user-guide/entries.md), [Installments](docs/book/src/user-guide/installments.md), [Foreign currencies](docs/book/src/user-guide/foreign-currency.md) |
| Budgets and planning | [Budgets and recurring](docs/book/src/user-guide/budgets.md), [Planning](docs/book/src/user-guide/planning.md), [Financial month start](docs/book/src/user-guide/financial-month.md) |
| Reports | [Graphs and export](docs/book/src/user-guide/graphs-export.md) |
| Notifications | [Notifications](docs/book/src/user-guide/notifications.md), [Set up email (SMTP)](docs/book/src/user-guide/notifications.md#set-up-email-smtp) |
| Sharing | [Sharing](docs/book/src/user-guide/sharing.md) |
| Importing | [Import from a hosted service](docs/book/src/user-guide/import.md), [Bank-mail import](docs/book/src/user-guide/bank-mail.md), [Review](docs/book/src/user-guide/review.md) |
| AI and agents | [AI assistant](docs/book/src/user-guide/assistant.md), [API tokens](docs/book/src/user-guide/api-tokens.md), [Agents (MCP)](docs/book/src/user-guide/agents-mcp.md) |
| Account security | [Two-factor and sessions](docs/book/src/user-guide/two-factor.md), [Delete your data](docs/book/src/user-guide/danger-zone.md) |
| Offline | [Offline reading (English)](docs/book/src/user-guide/offline.md), [Lectura sin conexión (Español)](docs/book/src/user-guide/offline.es.md) |
| Administration | [Administration](docs/book/src/user-guide/admin.md) |
| Contributing | [Contributing](docs/book/src/contributing.md), [Releases](docs/book/src/releases.md), [Adding a bank parser](docs/book/src/contributing-banks.md), [CHANGELOG](CHANGELOG.md) |

## Disclaimer

- CoinCraft is not affiliated with or endorsed by BAC, Banco Nacional, Davivienda, DAVIbank, Promerica, BCCR or Hacienda.
- Bank import only reads notification emails (read-only IMAP). It never logs into online banking.
- It is provided as is, without warranty, under the AGPL.
- You are responsible for your data and your backups.

## Contributing and license

Open an issue before large changes, then see [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md). Licensed under the GNU AGPL v3 or later, see [LICENSE](LICENSE); contributions are under the same license.
