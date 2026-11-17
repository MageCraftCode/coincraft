# backend (Rust)

Cargo workspace; crates in `crates/`: `api` (binary + lib `coincraft`), `vault`, `auth`.
Split out a crate only when a feature needs it; a crate with its own risk profile (vault, auth,
bank_import) gets its own CLAUDE.md when created.

## Rules
- No `unwrap()`/`expect()` outside tests. Errors go through one `AppError` → JSON response.
- Migrations live in `backend/migrations`: from `crates/api` use `#[sqlx::test(migrations = "../../migrations")]` / `sqlx::migrate!("../../migrations")`.
- SQL via `sqlx::query!`/`query_as!` (compile-checked). No SQL built from strings.
- Handlers stay thin: parse, authorize, call domain logic, map result.
- Every endpoint touching user data gets an authorization test (other user / no share /
  view-only share on a write must be refused).
- Tests use `#[sqlx::test]` against the dev Postgres (`just db-up`); each test gets a fresh DB.
- Money: `rust_decimal::Decimal`, serialized as string. Dates: `time` UTC in,
  formatted in the user's timezone out (`crate::tz`, the only module on `jiff`; `crate::dates` holds the shared formats).
- Config from env / Docker secret files only; secrets read from `/run/secrets/*`, not env.
- The server and coincraft-cli connect as `coincraft_app` (`app_pool`); migrations and sqlx compile
  checks use the owner `DATABASE_URL`. Tests: `testutil::state(pool)` runs app queries as
  `coincraft_app`; the raw `#[sqlx::test]` pool (superuser) is only for catalog checks and dumps.
- Queries on account, account_share, category, tag, entry, entry_tag only inside
  `db::as_user(pool, user_id)`; never set `app.user_id` any other way.
- RLS stops forgotten scoping, not SQL injection: the app role can call `set_config` itself,
  so all SQL stays parameterised via sqlx macros.
- A DB role that is superuser, BYPASSRLS or a member of another role is refused on every
  app-pool connection (`refuse_bypass`) and at startup with a one-line message (`check_app_role`).

## Security (do not weaken without an ADR in docs/adr/)
- Login passwords: Argon2id (m=64 MiB, t=3, p=1, tuned to ~300–500 ms) with a server
  pepper as Argon2 `secret`; PHC string; rehash on login when params change.
- Third-party credentials: envelope encryption, XChaCha20-Poly1305, random DEK per secret
  wrapped by a versioned KEK; AAD = `user_id|kind|secret_id|key_version`.
- Only audited RustCrypto / well-known crates; never hand-rolled crypto.
- Secrets in memory as `secrecy::SecretString`; `Debug` redacted; never logged.
- Session and API tokens: 256-bit random, only SHA-256 hash stored.
