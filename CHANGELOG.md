# Changelog

All notable changes to CoinCraft are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- Installment purchases and expense conversions support a one-time fixed or percentage commission, paid with the first installment or spread across the plan (#97). Both endpoints accept an optional `commission` object with decimal string `input` and booleans `percent` and `upfront`. Plan details include the purchase price, commission and total payable.

### Upgrading

- Apply migration 0063 before starting the updated app. Existing plans default to zero commission. Rolling back removes the commission breakdown while retaining the total and entries. Older versions cannot reconstruct an upfront commission correctly when undoing early payoff.

## [2026.12.3] - 2026-12-18

### Added

- An expense can be converted into a transfer in place (same entry id and history) from **Payment between your accounts** in its edit sheet: it stops counting as spending and a matching incoming leg is created on the chosen account. Converting again changes nothing and answers 409 `already_transfer`. New endpoints `POST /api/entries/{id}/convert-to-transfer` and `GET /api/transfers/suggest`. No migration.
- On Budgets, each budget lists the expenses it counts under its bar (each opens the entry), and a total card adds up all budgets with the excess when over. New endpoints `GET /api/budgets/total`, `GET /api/budgets/{id}/expenses` and `GET /api/entries/{id}`; budgets carry `expense_count`.
- An **About** tab in Settings shows the version and build, what is new in the installed version (its CHANGELOG section, in English), links to the documentation and repository, and the database and server connection state. The version line at the bottom of the other tabs links to it. New signed-in endpoint `GET /api/about`; `GET /api/health` is unchanged.
- Budget sharing (migration 0061): the owner shares a budget read-only by email from its form; the person sees the same bar, totals, expenses on accounts they can see, daily chart and history, and only a count and sum for expenses on accounts they cannot see. Shared budgets count in their total card. New endpoints `GET/PUT /api/budgets/{id}/shares` and `DELETE /api/budgets/{id}/shares/{user_id}`; `GET /api/budgets/{id}/expenses` now returns `{items, hidden}`; budgets carry `currency`, `shared` and `owner_name`, the total `shared_count`.
- Budgets can apply to a date range or to chosen months (migration 0062), not only to every month: a quarterly bill, a Christmas season, a one-month budget. A range has one limit and counts by local date; chosen months (up to 24) each get the limit, and carry-over is off unless you choose it. Budgets outside their period move to an **Outside this month** group and stay out of the total. Existing budgets keep repeating monthly, unchanged. Changing a budget's period asks for confirmation and starts it over (earlier limit versions and manual carry corrections are dropped). `POST`/`PATCH /api/budgets` take `period_kind`, `range_from`, `range_to` and `months` (new errors `range_end_before_start`, `months_empty`, `too_many_months`, `invalid_period`); budgets carry the same fields plus `state`, `state_date` and `counts_in_total`, and `GET /api/budgets/total` adds `outside_count` and `deferred`.
- The currency of an expense or income can be chosen in its form (CRC, USD or EUR), starting as the account's: you type the amount as it was charged, a card shows the amount in the account's currency with the rate, its day (the latest earlier day with a rate) and its source, and you can correct it; the typed amount and currency are kept as the entry's original, and both can be edited later. Balances, budgets and graphs use the account amount. Installments, split and recurring entries stay in the account's currency. `POST`/`PATCH /api/entries` take `original_amount` and `original_currency` (both or neither; new errors `original_incomplete`, `original_same_currency`, `original_not_supported`); `GET /api/transfers/suggest` also returns `rate`, `rate_date` and `source`. Splitting an entry or turning it into installments drops its original. Entries list what was charged under their description. No migration.
- Invitations can be managed from Administration: each shows its date and time and a status (open, expired or used), **Renew** gives an unused one a new link with 7 more days (the previous link stops working at once; the new one is shown once, with a Copy button), and **Revoke** (with confirmation) deletes an unused one. Links are still stored only as a hash and the list never returns one. Creating, renewing and revoking are written to the activity log (new event types `admin_invite_created`, `admin_invite_renewed`, `admin_invite_revoked`). New endpoint `POST /api/admin/invites/{id}/renew`; `GET /api/admin/invites` rows add `expired` and `created_by` (the creator's display name, only with more than one admin); `DELETE /api/admin/invites/{id}` now refuses a used invitation with 404. No migration.

### Changed

- Categories offer 148 icons (the 31 existing ones keep their names and look, 117 new) in a searchable picker grouped in 12 sections, with English and Spanish names; it opens as a bottom sheet on a phone and a dialog on desktop, and "Use this icon" confirms. The API now refuses an icon name outside that list with `invalid_icon` when a category is created or its icon changes; categories already saved with another name still list and can be edited. No migration.
- The budget detail page is gone: its daily spending chart and 12-month history now show under the budget's expenses when you expand it, and the pencil opens its form, which holds delete and the carry override.
- Links to an entry (`?entry=<id>`) open it even when it is outside the listed period or accounts.

### Fixed

- A shared budget is computed from the owner's own accounts for the people it is shared with. No migration.
- Graphs no longer show the previous total as current while a new one loads (after Reset category, a period change, hidden accounts or Show planned) or after a failed request: the figures are hidden at once, a loader appears after 200 ms, and an error now always comes with a Retry button, also when a graph had loaded before. No migration.
- A private ignore rule can no longer hide a purchase when a bank changes its email layout: an email whose sender and subject match a built-in bank format that cannot read it stays in **Not understood** instead of going to **Ignored**, and the rule dialog says so (`IgnorePreview` adds `built_in_format`). Other senders and subjects are ignored as before; existing rules follow the new behavior for new mail. Mail already ignored by a rule before this version stays ignored; only new mail is protected. No migration.
- The "New budget" button and the 80 % warning label now have readable contrast.
- The last lines of the installment dialogs (for example the note in **Early payoff**) are no longer covered by the sticky action row.
- The documentation screenshots were regenerated from the current app, and `just docs-shots` rebuilds them from fictitious data.

### Security

- Updated the frontend build tool (vite 8.4.4, GHSA-p4f5-76q4-ffq7: code execution through the dev server). Only a dev server exposed to the network was affected; CoinCraft ships a static build and does not run it in production.
- Updated the mail library (lettre 0.11.26) for five published advisories (RUSTSEC-2026-0665 to 0669: SMTP command and header injection, line-ending denial of service, and two in features CoinCraft does not use).
- Updated `ecdsa` to 0.17.1 (RUSTSEC-2026-0675, private key disclosure in P-521 prehash signing). CoinCraft has no P-521 code and was not affected.

### Upgrading

- Mail already ignored by a private ignore rule before this version stays in **Ignored**, including purchases hidden that way; only new mail is protected. Check **Ignored** for purchases you expected. No migration.
The app does not migrate by itself. Take a backup, stop the app (`docker compose stop app`), run `docker compose run --rm migrate`, then start it (`docker compose up -d app`), or use `just deploy`, which does these steps ([upgrade steps](docs/book/src/install.md)). This release has migrations 0061 and 0062.

- Migration 0062 adds the period columns to `budget` (`period_kind` defaults to `every`, so every existing budget is unchanged), with CHECK constraints; owner scoping and row-level security are untouched. Rolling back (the 0062 down migration) turns range and chosen-months budgets into every-month budgets and loses their period data; their limits and entries stay.
- Migration 0061 adds the `budget_share` table and the `pw_budget_owner()` function. `GET /api/budgets/{id}/expenses` changed shape (a list became `{items, hidden}`): update any client that reads it.

## [2026.12.2] - 2026-12-08

### Added

- The **Show planned** toggle (top bar; on a phone, the first row of the Period and accounts panel, except on Export, where it stays in the top bar) includes scheduled incomes and expenses in movement lists, period totals, graphs, budgets, Planning, and exports. The All movements page lists both incomes and expenses.
- The Overview list "Latest expenses" is now "Latest movements": it shows incomes as well as expenses, links to All movements and, with Show planned on, starts with up to two planned entries.
- Notification mail is sent from `CoinCraft <your sender address>`, and the SMTP sender and recipient settings accept `Name <address>` as well as a plain address; line breaks in them are rejected.
- From Review, create a private rule to ignore future emails with the same sender domain and exact subject, with an option to move matching emails already in the queue.
- Bank email import for Banco Nacional digital vouchers and Davivienda card purchase authorizations in CRC and USD.

### Changed

- **Show planned** is on by default. Exports made in the app use the selected period, and `/entries` opens All movements.
- With Show planned on, the daily average in Graphs divides by every day of the period, not only the days so far, so for the current period it can drop.

### Security

- OIDC requires a verified email for sign-in and linking, limits sign-in starts per client address and logs account creation. Creating an account on first sign-in is off unless the operator enables it. Operators can clear one deleted provider identity with `coincraft-cli clear-deleted-oidc-identity`.
- Pre-upgrade database dumps are encrypted with a post-quantum age key when the public recipient is configured; the deploy script stops before changing services if the encrypted backup fails. The new-install guide provisions the key off the server.
- Every outbound TLS client (SMTP, IMAP, LLM, FX rates, Telegram, Web Push, OIDC) uses rustls on aws-lc-rs and offers the hybrid post-quantum key exchange X25519MLKEM768, falling back to classic groups with servers that lack it ([ADR 0005](docs/adr/0005-outbound-tls-aws-lc-rs.md)). The Docker build compiles aws-lc-sys.
- New installs get TLS to PostgreSQL: `deploy/compose.secure.yml` runs PostgreSQL 18 with `ssl=on`, TLS 1.3 and `X25519MLKEM768` offered first, and the backend connects with `sslmode=verify-full` and a CA generated by `deploy/setup-db-tls.sh`. The database rejects plaintext TCP connections, and `migrate` prints the underlying connection error (for example a TLS verification failure). `prefer` and `require` do not verify certificates: see Security in the guide. Existing installs are unchanged.
- Update serde_json to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).

### Fixed

- The three summary cards of Planning no longer cut large amounts on a phone: they use fewer columns when the longest amount does not fit in three.
- Large amounts are no longer cut off with an ellipsis in the transfer, expense and income forms: the amount shrinks to fit its field (down to 16 px) while short amounts keep their size.
- The transfer form no longer accepts an amount with more than two decimals (one keypad tap on `700.00` gave `700.005`): Save is disabled with the same invalid-amount message as the expense form, and a stored four-decimal amount that is not edited still saves unchanged.
- The Review badge counts what you can act on: "To review" in the selected period (accounts not hidden, accounts you can edit) plus "Not understood", "Unassigned account" and "To decide". It no longer counts entries in other periods, in hidden accounts or in view-only shared accounts. Instead of `In this period · Total`, the "To review" tab says how many more are in other periods or in hidden accounts, each with a Show button. `GET /api/summary` gets a `review` object; `to_review` is unchanged. Un-hiding an account from the panel right after the page loaded now also refreshes the Review list, not only the badge.
- Offline, **Show planned** off no longer hides entries whose date has passed since the download, and they stop showing as planned.
- The iPhone Home Screen app can enable push even when other devices are registered. Notification settings show progress and recovery steps when setup is blocked or cannot finish; the "blocked" warning goes away once you allow notifications and enable again, and a failed refresh of the device list no longer reports a successful enrolment as failed.
- The activity log no longer slows down as events pile up: its access check ran once per event and now runs once per query (a count over 150,000 events went from about 1 s to 10 ms).
- `just deploy` now removes leftover `backups/.partial.*` directories from an interrupted earlier deploy, after a successful deploy.

### Upgrading

The app does not migrate by itself. This release has migrations 0058, 0059 and 0060: stop the app (`docker compose stop app`), run `docker compose run --rm migrate`, then `docker compose up -d app`, or use `just deploy`, which does these steps ([upgrade steps](docs/book/src/install.md)). Rolling back 0059 with its `.down.sql` file deletes the Review ignore rules.

- Migration 0058 adds the narrowly scoped operation used by the deleted OIDC identity command.
- Migration 0059 restricts Review ignore rules to their owners and prevents duplicate rules for the same sender domain and subject.
- Migration 0060 changes the activity log's read policy to evaluate the administrator check once per query. Access is unchanged.
- OIDC: before upgrading, check that the provider's ID token carries `email_verified: true`. Sign-in and linking now need it, including for users who are already linked; a user it blocks recovers through the provider fix or an operator `coincraft-cli reset-password`, then links again ([details](docs/book/src/install.md#verified-email-requirement)). Creating an account on first sign-in is now off: set `COINCRAFT_OIDC_ALLOW_PROVISIONING=1` in your stack's `.env` (and carry the variable over into its `compose.yml`) to keep allowing it.
- With **Show planned** on (the default), period totals and what is left, graphs, how much of each budget is used, Planning and exports made in the app include entries with a future date and recurring ones not yet created, so the numbers can change without any change in your data. Turn it off in the top bar (on a phone, in the Period and accounts panel) to see only what has happened. Account balances and budget alerts keep counting only what has happened. API and MCP clients that do not send the parameter get the same numbers as before.
- Offline copies saved by the previous version have no totals that include planned amounts: refresh them online before going offline.
- Banco Nacional and Davivienda mails are now read by the built-in reader, so your own pattern for either domain is used only for mails the built-in reader does not read. New purchases arrive with the bank "Banco Nacional" or "Davivienda", which no card is mapped to yet: they wait in "Unassigned account" until you map the card again. Nothing is lost or booked twice.
- Notification email now shows `CoinCraft` as the sender name on every install. A mail filter that matches the old name needs the sender address instead.
- Existing stacks can keep PostgreSQL 17 and their plain database connection. Moving to PostgreSQL 18 with TLS is optional (dump and restore into a new volume, keeping the old one for rollback): see [Operations](docs/book/src/operations.md#moving-to-postgresql-18-and-tls-optional). New installs run `deploy/setup-db-tls.sh` before the first start, as the [install guide](docs/book/src/install.md#encrypted-database-connection-new-installs-recommended) describes.
- Existing stacks can enable encrypted pre-upgrade dumps by installing age 1.3.0 or newer and adding `secrets/coincraft_backup_recipient` as described in the [install guide](docs/book/src/install.md#encrypted-database-backups). Keep the private identity off the server. Stacks without a recipient continue to write plaintext dumps.

### For contributors

- Contributor rules: how to take, update and close an issue.
- Issue and pull request templates with acceptance criteria, and the security defaults decision for encrypted dumps and TLS to PostgreSQL ([ADR 0006](docs/adr/0006-security-defaults.md)).
- Secret scanning also flags post-quantum age identities (`AGE-SECRET-KEY-PQ-1...`). `just test-backup` runs the encrypted-dump test, which also restores a legacy plaintext dump and checks that no private age key is stored in the stack directory. `just test-db-tls` tests the `sslmode` behaviour against disposable servers.
- The pre-push leak check no longer blocks updating a branch because of commits already published on the remote through another branch (a merged-in release, GitHub merge commits); it scans only commits not on any remote-tracking ref, as for new branches. It relies on the local tracking refs, so `git fetch` first.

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
