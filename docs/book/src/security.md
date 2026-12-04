# Security

## Threat model in short
Designed so that a curious family member, or a compromised browser session of one user, does not expose other users' data (scoping is enforced in queries and by PostgreSQL row-level security, and the admin role does not grant reading other users' entries), and so that a stolen database dump does not expose passwords or third-party credentials. A dump or backup **does** contain every user's entries, amounts and notes in plain form: encrypt backups and protect the disk.
It does not defend against a compromised host (root on the server can read process memory and secrets).

## What is encrypted
- **Login passwords**: Argon2id (64 MiB, t=3, p=1) with a server-wide **pepper** kept in a file outside the database, so a dump alone cannot be cracked offline. Policy: 12+ characters, zxcvbn score 3 or more.
- **Third-party credentials** (mail app passwords, SMTP password, Telegram bot token, LLM keys, the Web Push signing key, two-factor seeds): envelope encryption with XChaCha20-Poly1305. Each secret has its own random key (DEK), wrapped by the **KEK** from `coincraft_kek`. The owner, kind and row id are bound into the ciphertext, so a copied row does not decrypt for someone else. Keys are write-only: no API answer or log returns them.
- **Financial data** (entries, amounts, notes) is stored as ordinary database rows, not encrypted per field. Protect the database volume and its backups (disk encryption, restricted access).
- Attachments are plain files in the attachments volume, readable only through the authenticated API.

## Access control
- Every row has an owner. Access is the owner or an explicit share (read or write), enforced in queries **and** by PostgreSQL row-level security (all user data tables; the `secret` table, which holds only encrypted credentials, has no RLS: its queries are scoped by user and each row's encryption is bound to its owner, so a row copied to another user does not decrypt). The app connects as a low-privilege role subject to RLS; migrations run as a separate owner role the app never receives.
- Sessions: random cookie (`Secure`, `HttpOnly`, `SameSite=Strict`), 7 days idle and 30 days absolute (30 and 90 when the user ticks "Keep me signed in"); users can list and revoke sessions. A trusted device (cookie `__Host-cc_trust`, only its SHA-256 hash stored, 30 days, per user) skips the two-factor code at sign-in but never the password or its throttle; it is revoked on password or email change, two-factor changes, recovery-code use and admin reset or disable. State-changing API calls must be same-origin.
- Optional TOTP two-factor with 10 single-use recovery codes. Login attempts are throttled per IP and per account, with a cap on concurrent password hashing.
- Personal API tokens (`cc_...`) are shown once and stored only as a hash; scopes `read`, `entries:write`, `budgets:write`, `accounts:write`, `categories:write` and `delete` (see [Agents (MCP)](user-guide/agents-mcp.md); `/mcp` refuses requests from the public tunnel); they stop working when a user is disabled.

## Mail access is read-only
Bank-mail import logs in over IMAP with the user's own app password and only reads. The importer does not delete, move, or change flags.

## Requiring two-factor
An admin can require two-step verification for the whole instance (Administration, Policy). It is enforced on the server for every request, not only in the UI: a user without two-factor gets `403 totp_required_by_policy` on everything except reading their profile, setting two-factor up and signing out, and API tokens and MCP clients of such a user are refused until they have it. An admin can only switch it on once their own account has two-factor.

## Audit log
Security-relevant events (sign-ins, 2FA changes, tokens, purges, admin actions, MCP writes) go to an append-only table that only admins can read (row-level security through an admin check; the application role has no UPDATE or DELETE on it) and that is pruned after 12 months. It stores ids, names and counts, never a password, code, token, typed email of an unknown account or amount. Failed sign-ins for unknown addresses keep the client IP and a pepper-keyed hash of the email.

## AI assistant data flow
The assistant is optional and only proposes **parsers** for bank emails. Sample emails are anonymized on the server first (names, account and card numbers, and merchants are masked; your name and any holder names you list are always removed). At most 3 samples of up to 8 KiB are sent, to the provider you chose: Anthropic, OpenAI, or an OpenAI-compatible endpoint (for example a local model) configured by the admin. Your real emails are parsed locally and never sent. API keys are encrypted and write-only; prompts and responses are not logged. Link-local addresses (cloud metadata) are blocked for custom endpoints.

## Outbound connections by default
A fresh install makes no outbound calls that carry data: the hourly exchange-rate job is on, but without a BCCR access token it fails before sending anything (set the token, or the source to Manual, in Administration), and the euro rate is read from the public Hacienda endpoint only once a USD rate exists. Everything else is off until a user or admin configures it: SMTP, Telegram, Web Push (needs a browser subscription), the AI provider, the hosted-service import, IMAP and the EUR indicators.

## What an administrator can and cannot do
An admin cannot read other users' entries through the app. An admin **can** create a password-reset link for any other user, and the link needs no second factor, so for a user without two-factor that is a full takeover of the account; the only brake is the notice the user receives on their channels. Treat the admin role as fully trusted, keep it to people you would give the keys to, and turn on two-factor for admins. There is no way to require two-factor for all users, and no passkey support (TOTP only).

## Audit trail
What exists: one `audit:` log line (ids only) for password-reset links and resets, email changes and an operator disabling two-factor (`docker compose logs app | grep audit:`), and the "Created by agent" mark on entries an agent creates. What does not: sign-ins, token creation or revocation, share changes, user disable, deletions, and any MCP access log. "Who changed or deleted this?" cannot be answered today; restore from backup is the only history.

## What stays on the server
Passwords, the pepper, the KEK, stored credentials, your ledger and your real bank emails. One opt-in exception: if you switch on *Alert on every transaction* (off by default), each transaction's **amount, description and account** is sent to the channels you enabled: Telegram's servers, your SMTP server and the browser vendor's push service (Web Push payloads are encrypted end to end between the server and the browser, so the vendor does not read them; email subjects carry the notice text, so amounts also appear in subject lines, mail logs and lock-screen previews). Every other notice carries no amounts. Outbound calls are only: the ones you configure (SMTP, Telegram, Web Push services, the AI provider, the hosted-service import, FX rate source, IMAP).

## Reporting a vulnerability
Do not open a public issue. Use GitHub private vulnerability reporting: on the repository, **Security, Report a vulnerability**.

## Database connection
A new install encrypts the backend-to-PostgreSQL connection and verifies the server (see [Install](install.md#encrypted-database-connection-new-installs-recommended)): PostgreSQL 18 offers `X25519MLKEM768` first and still accepts `X25519` and `prime256v1`, and the backend, which also offers the hybrid group, connects with `sslmode=verify-full` and the install's own CA. Certificates themselves are classical (post-quantum signatures are out of scope). The server rejects plaintext TCP connections (`sslmode=disable` fails with a `pg_hba.conf rejects connection` error). An install that stays on `compose.yml` alone keeps the plain connection, which never leaves the internal compose network.

What the `sslmode` in `DATABASE_URL` means in the backend's database client (sqlx):

| `sslmode` | Behaviour |
|---|---|
| `disable` | Never uses TLS. |
| `prefer` (the default) | Uses TLS when the server offers it, plain otherwise. It does **not** fall back to plaintext when the server offers TLS and the handshake then fails: the connection fails. It does not check the certificate. |
| `require` | TLS or fail. It does not check the certificate, **not even when `sslrootcert` is given**. |
| `verify-ca` | TLS, certificate must chain to a trusted CA (`sslrootcert` is added to the built-in public roots); the name is not checked. |
| `verify-full` | As `verify-ca` and the server name (`db`) must match the certificate. This is what the secure overlay sets. Against a server without TLS it fails with `server does not support TLS`. |

Only `verify-ca` and `verify-full` protect against someone impersonating the database. The `PGSSLMODE` environment variable (and `PGSSLROOTCERT`) changes the default for a `DATABASE_URL` that has no `sslmode`, so check the container's environment if a connection behaves unexpectedly. `deploy/test-db-tls.sh` demonstrates each of these against disposable servers.
