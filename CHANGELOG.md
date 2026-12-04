# Changelog

All notable changes to CoinCraft are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Security

- OIDC requires a verified email for sign-in and linking, limits sign-in starts per client address, and logs account creation. First-sign-in account creation is off unless the operator enables it. Operators can clear one deleted provider identity with `coincraft-cli clear-deleted-oidc-identity`.
- The new-install guide provisions an off-server, post-quantum age identity. The deploy script encrypts pre-upgrade database dumps when the public recipient is configured and stops before changing services if the encrypted backup fails.
- Every outbound TLS client (SMTP, IMAP, LLM, FX rates, Telegram, Web Push, OIDC) now uses rustls on aws-lc-rs and offers the hybrid post-quantum key exchange X25519MLKEM768, falling back to classic groups with servers that lack it ([ADR 0005](docs/adr/0005-outbound-tls-aws-lc-rs.md)). The Docker build compiles aws-lc-sys. The database connection is unchanged (plain, inside the compose network).

### Fixed

- The pre-push leak check no longer blocks updating a branch because of commits already published on the remote through another branch (a merged-in release, GitHub merge commits); it scans only commits not on any remote-tracking ref, as for new branches. It relies on the local tracking refs, so `git fetch` first.

### Changed

- Contributor rules: how to take, update and close an issue.
- Issue and pull request templates with acceptance criteria, and the security defaults decision for encrypted dumps and TLS to PostgreSQL ([ADR 0006](docs/adr/0006-security-defaults.md)). Documentation only.

### Upgrading

- Migration 0058 adds the narrowly scoped operation used by the deleted OIDC identity command. Set `COINCRAFT_OIDC_ALLOW_PROVISIONING=1` to keep allowing provider-assigned users to create an account on first sign-in. Already-linked users can sign in when the provider reports a verified email.
- Existing stacks can enable encrypted pre-upgrade dumps by installing age 1.3.0 or newer and adding `secrets/coincraft_backup_recipient` as described in the [install guide](docs/book/src/install.md#encrypted-database-backups). Keep the private identity off the server. Stacks without a recipient continue to write plaintext dumps.

## [2026.12.1] - 2026-12-03

### Upgrading

Migrations 0056 and 0057 add OIDC identity links and retain a hash of each deleted linked
identity to prevent automatic re-creation. Set a local password for each provider-only
user before reversing migration 0056.

### Added

- Optional OpenID Connect sign-in with provider-managed application assignment, account creation on first sign-in, explicit linking for existing accounts, and optional local passwords.
- Settings `COINCRAFT_OIDC_ENABLED` (default `0`), `COINCRAFT_OIDC_ISSUER`, `COINCRAFT_OIDC_ORIGIN`, `COINCRAFT_OIDC_CLIENT_ID` and `COINCRAFT_OIDC_CA_FILE`, passed through by `deploy/compose.yml`.

### Changed

- A password change or reset (reset link or `coincraft-cli reset-password`) removes the linked provider identity; adding a first password to a provider-only account keeps it.

### Security

- Upgrade `calamine` to 0.39, a test-only dependency (RUSTSEC-2026-0628).
- `cargo deny` ignores RUSTSEC-2023-0071 (`rsa`): OIDC only verifies with RSA public keys ([ADR 0004](docs/adr/0004-oidc-token-verification.md)).

## [2026.12.0] - 2026-12-02

### Upgrading

New migrations 0036 to 0055 (two-factor-disabled notice, instance settings, activity log, admin users, required two-step verification, bank-template overrides, rule matching, review undo, account idempotency, recurring transfers, hidden accounts, remembered sign-in, OAuth, side of the + button, account order, account last4, rule match-days default, regex merchant patterns): back up, then run `docker compose run --rm migrate` before `docker compose up -d`, as for any upgrade. Migration 0055 makes `bank_rule.merchant_norm` nullable (a rule has an exact merchant or a pattern); its down migration deletes the pattern rules.

### Added

- Merchant pattern rules: a bank-import merchant rule can match by regular expression (whole merchant, case-insensitive, repeated spaces as one) instead of one exact text; exact rules win, two matching patterns apply nothing and the movement goes to Review; 200 characters and 100 patterns per user. *Pattern (advanced)* and *Test* in the rule dialog, `GET /api/bank-import/rules/preview`, MCP `bank_rule_preview`, `update_recurring` `bank_merchant_pattern`, and `recurring_rules` shows the flag (migration 0055). See [Bank-mail import](docs/book/src/user-guide/bank-mail.md).
- MCP: `recurring_rules` lists the recurring rules with the bank merchant each is linked to, and `update_recurring` takes `bank_merchant` (`PATCH /api/rules/{id}`) to link a rule to a merchant, or `null` to unlink; account owner only. `create_recurring` lists `transfer` among its kinds.
- Account order: each user orders their accounts by dragging or with the arrows, in the accounts panel and in Settings, Accounts; the entry form, the panel and the MCP `accounts` tool follow it (`PUT /accounts/order`; `sort_order` stays as a tiebreak; migration 0052).
- Settings: choose the side of the + button on small screens (migration 0051); the tag picker searches as you type and offers to create the tag, and Enter picks an exact match or creates it.
- `just deploy` (`deploy/deploy.sh`): one command to upgrade the stack in `COINCRAFT_STACK`. It builds the committed `main`, dumps the database, migrates, switches and waits for health; it rolls back to the previous image if the switch fails before any migration ran, and otherwise leaves the app stopped with the dump path printed. Prunes old rollback images and dumps (`COINCRAFT_DEPLOY_KEEP`).
- Connect the Claude app to `/mcp` with OAuth 2.1 (needs `PUBLIC_URL`; migration 0050): sign in, choose the permissions on a consent page, and revoke the app in Settings, API tokens, Connected apps.
- Sign-in: "Keep me signed in" (30 days idle / 90 absolute), "Don't ask for the code on this device for 30 days" (trusted devices, listed and removable in Settings, Security; migration 0049) and "Remember my username".
- Require two-step verification (Administración → Política): users without it are sent to a forced setup screen on their next request and cannot do anything else; their API tokens and MCP are refused with `totp_required_by_policy` until it is on. The admin sees who still lacks it.
- Administración → Usuarios: name, role, two-factor and last sign-in columns; delete a user (password, second factor and a typed word; optional transfer first; never the last admin) and transfer account ownership to another user (categories and tags are remapped by name; both people are notified). Every action is in the activity log.
- Regenerate recovery codes (Seguridad): needs the password and a current authenticator code; the old set is invalidated in the same transaction and the new one is shown once, with copy and download.
- Activity log (Administración): sign-ins, 2FA changes, tokens, purges, admin actions, bank-mailbox connections and MCP writes, with filters and 12-month retention; only admins can read it.
- Import: the importer now has a named provider, Toshl Finance, listed in Settings under "Import services" (was "Import token") with its own token card and help link, and the Import data page reads "Import from Toshl Finance". The API address is built in (`COINCRAFT_IMPORT_URL` now only overrides it); new `GET /api/import/providers`; `import_help_url` left `GET /api/me` (it is on the provider). The token is still the `import_token` secret, so nothing to migrate.
- Version in `/api/health`, and version plus build commit at the bottom of Settings (`COINCRAFT_COMMIT` build argument, `dev` when unset).
- Administration: connection diagnostics (derived client IP, peer, proxy match, `/mcp` refusal) and an MCP on/off switch (migration 0037; on by default, off makes `/mcp` answer 404).
- Balance adjustment: `POST /api/accounts/{id}/adjust` and the MCP tool `adjust_balance` write one `adjustment` entry so an account lands on a target balance (negative allowed; nothing is written when it already matches). Adjustments count in balances, never in expense or income totals, and send no entry alert.
- `coincraft-cli disable-totp`: turns off two-factor for a user who lost the authenticator and the recovery codes, even without the KEK; revokes their sessions and tokens and notifies them in the app and on their channels.
- Email notices are sent as a plain-text part plus a branded HTML part with the logo.
- A security notice (app and channels) when an operator turns off a user's two-factor.
- Documentation: screenshots, and pages for installments, foreign currencies, the financial month start, deleting your data, the CLI tools and the installment tools of the MCP endpoint.

- Pending recurring charges show in a Planned block in the Expenses and Incomes lists (frequency chip, Variable chip, not counted in totals); tapping one opens the recurring-entry dialog. Planning, Upcoming now shows each item's description.

### Changed

- Recurring rules created without `match_days` now get a 5-day margin instead of 3 (migration 0054); recurring rules imported from the previous app get 5 days too; existing rules keep theirs.
- Telegram notices are now HTML messages (`parse_mode=HTML`): a bold "CoinCraft" title with one round icon per kind (🔴 expense, 🟢 income, 🔵 transfer, ⚠️ budget at 80 %, ‼️ budget at 100 %, 🟣 security, ✅ test, and so on), a detail line, and a text link ("Abrir movimiento") instead of the raw URL. Names and descriptions are HTML-escaped once; the body is capped at 4096 characters (an oversized link is dropped, the alert is not); an entry text that cannot be parsed falls back to the raw text with its link. No migration, no new setting. Push, email and in-app text are unchanged. See [Notifications](docs/book/src/user-guide/notifications.md).
- Changing a cuota's category also changes the later cuotas of its plan (paid ones and other fields are left alone).
- Category colors are consistent between the Expenses/Incomes donut and the graphs.

## [0.1.0] - 2026-11-13

First release.

### Upgrading

Back up the database and the attachments volume, then run `docker compose run --rm migrate` before `docker compose up -d`. See Operations → Upgrades in the documentation.

### Added

- Ledger: expenses, incomes, transfers between accounts, balance adjustments and split entries, with attachments and locations.
- Idempotent entry creation, so retried imports and API clients never duplicate data.
- Accounts with balances and limits, plus per-account sharing with view or edit roles.
- Categories and tags, with a tag-bubble view sized by amount.
- Budgets with carry-over, a daily hint and notices at 80 % and 100 %.
- Planning: recurring rules, planned entries and a balance projection.
- Installments: 0% purchase plans with early payoff.
- Graphs for expenses and incomes, a movement table, a locations map and a daily chart on the summary with incomes and amount tooltips.
- Configurable financial month start.
- Export to CSV and XLSX with per-kind category filters.
- Import from an external hosted finance service: preview, category merge, progress and a diff report; budgets and recurring rules included.
- Bank-email import (BAC, Promerica, DAVIbank/Scotiabank) from a Gmail mailbox (read-only IMAP with an app password), per user and optional, with a six-step onboarding.
- Review queues for imported movements, including pairing of mirrored transfers and card payments.
- AI assistant that learns new bank email formats from your own API key or an OpenAI-compatible endpoint.
- Foreign-currency card purchases confirmed in Review.
- Daily reference exchange rates for other currencies published by the central bank (JPY, CHF, CAD, GBP, MXN, SEK, KRW, GTQ, HNL, NIO, DKK, NOK, ARS, COP, BRL), used to suggest the converted amount for foreign card purchases in Review.
- Exchange rates: BCCR for USD, euro from the public Hacienda and BCCR sources, a generic JSON source and manual rates, with fallback.
- Notifications by web push, email and Telegram, with an in-app bell, entry reminders, per-transaction alerts and a monthly report.
- MCP server for AI agents (intended for the local network; block `/mcp` on any public proxy, see Install), with scoped personal API tokens (`cc_` prefix) and read, write, plan and delete tools.
- Two-factor authentication (TOTP) with a QR code and single-use recovery codes.
- Password reset by admin-issued links and by CLI.
- Profile tab: display name, email change and password change.
- Purge options: delete your user, all your movements, or one account's movements.
- Installable PWA with offline shell and reconnect handling.
- Spanish and English interface, chosen from the browser language.
- CoinCraft coin-shine loader on long actions.
- `RUST_LOG` log filtering and a `coincraft-cli` for admin tasks (create admin, rotate key, reset password, fetch and probe exchange rates, run migrations, print the OpenAPI document).
- Documentation site (mdBook): install, configuration, operations, security and a user guide.

### Changed

- Future-dated entries count as planned, not spent.
- Structured API token list with a created-token dialog.

### Security

- Third-party credentials are stored encrypted with envelope encryption and a rotatable key; they are never returned by the API or written to logs.
- Argon2id password hashing with a server-side pepper; login throttling with backoff; sessions and API tokens are revoked on password change.
- Row-level security in Postgres on the user-owned data tables (the encrypted `secret` table is the exception: it is scoped by queries and bound to its owner by authenticated encryption), enforced under an unprivileged application role.
- Outbound requests (rate sources, imports) go through an SSRF guard.
- Attachments are type-sniffed and served only to users allowed to see the entry.
- Trust only pinned reverse-proxy IPs for client addresses.
