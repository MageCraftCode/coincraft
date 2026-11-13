# CoinCraft

[![License: AGPL v3](https://img.shields.io/badge/license-AGPL--3.0-blue.svg)](LICENSE)

![CoinCraft Overview: balance, daily chart and latest entries](docs/book/src/images/overview.png)

Self-hosted personal finance, built for households in Costa Rica (CRC, USD and EUR only; BAC, Promerica and DAVIbank/Scotiabank CR bank emails): track expenses and incomes, budgets and planning, share accounts with family, and optionally import bank notification emails. Rust + SvelteKit + PostgreSQL 17, Spanish and English UI.

- Accounts in CRC, USD and EUR; categories, tags, splits, receipts
- Budgets with carry-over, recurring entries, planning forecast, financial month start
- 0 % installment plans with early payoff
- Graphs, CSV/XLSX export
- Notifications: in-app, Web Push, email, Telegram, with optional alerts on every transaction
- Per-account sharing with other users, enforced by PostgreSQL row-level security
- Credentials encrypted at rest (envelope encryption), Argon2id + pepper passwords
- Bank-mail import (BAC, Promerica, DAVIbank/Scotiabank CR) with an optional AI assistant for new formats
- Built-in MCP server so an AI agent on your network can read and record entries with a scoped token (see the Agents page of the book)
- Installable PWA

**Docs**: [Install](docs/book/src/install.md), [Operations](docs/book/src/operations.md), [Security](docs/book/src/security.md), [FAQ](docs/book/src/faq.md); `docs/book` (build with `mdbook build docs/book`, or `just docs`; start with [Install](docs/book/src/install.md)).
**Contributing**: [CONTRIBUTING.md](CONTRIBUTING.md).

Status: version 0.1.0 (first release, see [CHANGELOG](CHANGELOG.md)), single maintainer; images are built from source. Quick start: [Install](docs/book/src/install.md).

Licensed under the GNU AGPL v3 or later (inbound = outbound: contributions are under the same license); see [LICENSE](LICENSE).
