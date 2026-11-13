# CoinCraft

![CoinCraft Overview: balance, daily chart and latest entries](docs/book/src/images/overview.png)

CoinCraft is a self-hosted personal finance app: expenses, incomes, transfers, budgets, planning and graphs, with per-account sharing for a household. The backend is Rust (axum + sqlx) on PostgreSQL 17 with row-level security, the frontend is a SvelteKit SPA, and it can import bank notification emails, run an optional AI assistant and expose an MCP server for agents.

Version 0.1.0 ([CHANGELOG](CHANGELOG.md)), single maintainer, images are built from source. Licensed under the GNU AGPL v3 or later ([LICENSE](LICENSE)).

## Contents

- [Features](#features)
- [Quick start (development)](#quick-start-development)
- [Self-hosting](#self-hosting)
- [Documentation](#documentation)
- [Contributing and license](#contributing-and-license)

## Features

- **Ledger**: expenses, incomes and transfers in CRC, USD and EUR, with stored exchange rates (BCCR and Hacienda) and card purchases made in a foreign currency ([Entries](docs/book/src/user-guide/entries.md), [Foreign currencies](docs/book/src/user-guide/foreign-currency.md)).
- **Accounts and sharing**: share an account with another user with a chosen permission, enforced in queries and by PostgreSQL row-level security ([Sharing](docs/book/src/user-guide/sharing.md)).
- **Budgets and planning**: budgets, recurring charges, planned entries, 0 % installment plans with early payoff, and a configurable financial month start ([Budgets](docs/book/src/user-guide/budgets.md), [Planning](docs/book/src/user-guide/planning.md), [Installments](docs/book/src/user-guide/installments.md), [Financial month](docs/book/src/user-guide/financial-month.md)).
- **Graphs**: donut charts by category, daily and monthly totals ([Graphs and export](docs/book/src/user-guide/graphs-export.md)).
- **Bank email import**: read-only Gmail over IMAP, with BAC, Promerica and DAVIbank parsers, a review queue, merchant rules, and links from movements to planned charges with amount and day margins ([Bank-mail import](docs/book/src/user-guide/bank-mail.md), [Review](docs/book/src/user-guide/review.md)).
- **Import and export**: import from the previous finance app, export to CSV or XLSX ([Import](docs/book/src/user-guide/import.md)).
- **Notifications**: in-app, email, Web Push and Telegram, with optional per-transaction alerts ([Notifications](docs/book/src/user-guide/notifications.md)).
- **AI assistant and agents**: an assistant that helps with new bank email formats using anonymized text, an MCP server and scoped API tokens ([AI assistant](docs/book/src/user-guide/assistant.md), [Agents (MCP)](docs/book/src/user-guide/agents-mcp.md), [API tokens](docs/book/src/user-guide/api-tokens.md)).
- **Security**: Argon2id passwords with a pepper, TOTP two-factor with recovery codes, an admin policy to require 2FA, a 12-month audit log, and envelope encryption for third-party credentials ([Security](docs/book/src/security.md), [Two-factor](docs/book/src/user-guide/two-factor.md)).
- **Administration**: manage users, transfer or delete their data, connection diagnostics ([Administration](docs/book/src/user-guide/admin.md), [Operations](docs/book/src/operations.md)).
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

Open <http://localhost:5173>.

Run the full gate (format, clippy, svelte-check, tests, dependency audits, Playwright e2e). It needs port 8088 free, so stop `just dev-api` first:

```sh
just check
```

## Self-hosting

Build the image from source with `deploy/Dockerfile` and run it with [`deploy/compose.yml`](deploy/compose.yml); [`deploy/secrets.example/`](deploy/secrets.example) lists the secret files by name only, and [`.env.example`](.env.example) lists the settings. The step-by-step guide (secrets, database, first admin, HTTPS reverse proxy, upgrades) is [Install](docs/book/src/install.md); every setting is explained in [Configuration](docs/book/src/configuration.md).

## Documentation

The documentation is an mdBook in `docs/book` (`just docs` builds it into `docs/book/book`; needs `mdbook`).

- [Overview](docs/book/src/overview.md), [FAQ](docs/book/src/faq.md)
- Running it: [Install](docs/book/src/install.md), [Configuration](docs/book/src/configuration.md), [Operations](docs/book/src/operations.md), [Security](docs/book/src/security.md)
- [User guide](docs/book/src/user-guide/README.md): [accounts](docs/book/src/user-guide/accounts.md), [entries](docs/book/src/user-guide/entries.md), [budgets](docs/book/src/user-guide/budgets.md), [planning](docs/book/src/user-guide/planning.md), [bank-mail import](docs/book/src/user-guide/bank-mail.md), [AI assistant](docs/book/src/user-guide/assistant.md), [agents (MCP)](docs/book/src/user-guide/agents-mcp.md), [administration](docs/book/src/user-guide/admin.md)
- [Adding a bank parser](docs/book/src/contributing-banks.md)
- [CHANGELOG](CHANGELOG.md)

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md). Contributions are under the same license as the project: GNU AGPL v3 or later, see [LICENSE](LICENSE).
