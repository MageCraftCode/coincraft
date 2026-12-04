# Overview

CoinCraft is a self-hosted personal finance app: expenses, incomes, transfers, budgets,
planning, graphs, CSV/XLSX export, sharing between family members, and an optional per-user
import of bank notification emails. Rust (axum + sqlx) backend, SvelteKit single-page frontend
(installable PWA), PostgreSQL 17. The UI is in Spanish and English (chosen per user).

License: AGPL-3.0 (see `LICENSE`). If you modify CoinCraft and let other people use your version over a network, the license requires you to offer them the corresponding source code. Self-hosting, forking and contributing are welcome.

## Who it is for
Built for households in Costa Rica: currencies are CRC, USD and EUR (more cannot be added), bank-mail parsers cover BAC, Banco Nacional, Davivienda, DAVIbank/Scotiabank CR and Promerica, exchange rates come from the central bank (Banco Central de Costa Rica, BCCR), and the default timezone is `America/Costa_Rica` (changeable per user). Not for you if you need other currencies, other banks without writing a parser (the [AI assistant](user-guide/assistant.md) can help), file import from other apps (CSV/XLSX import is not supported), or a hosted service. Optional, read-only offline access for downloaded data is documented in [English](user-guide/offline.md) and [Spanish](user-guide/offline.es.md).

## Features
![The Overview page in the dark theme](images/overview.png)

- Accounts in CRC, USD and EUR, categories, tags, a location per entry, receipt attachments.
- Expenses, incomes, transfers, split entries.
- Budgets with carry-over, recurring entries, planning (forecast), and a configurable financial month start.
- 0 % installment plans with early payoff.
- Graphs and CSV/XLSX export.
- Notifications: in-app, Web Push, email (SMTP), Telegram.
- Sharing accounts with other users of the instance (read or write).
- Import from a supported hosted finance service through its personal API token.
- Bank-mail import (BAC, Banco Nacional, Davivienda, DAVIbank/Scotiabank CR, Promerica) with a review queue, including card purchases in other currencies.
- An MCP endpoint so AI agents on your network can read and record with a scoped token.
- Profile (name, email, password) and options to delete your movements or your user.
- Optional AI assistant that proposes parsers for new bank email formats.

## Requirements
- Docker with Compose v2 on Linux. x86-64 is what is built and tested; arm64 is untested.
- About 1.5 GiB RAM headroom (containers are capped at 512 MB app + 1 GB database), a few hundred MB of disk plus your attachments.
- A reverse proxy with HTTPS for real use: Secure cookies, the PWA and Web Push need it.

## Status
Single-maintainer project in active development. The first release is 0.1.0 (see the [Changelog](changelog.md)). There are no published images: you build the image from source. Milestone tags (`m<N>-done`) are internal, not releases.


## Where next
[Install](install.md), [Configuration](configuration.md), [Operations](operations.md),
[User guide](user-guide/README.md).
