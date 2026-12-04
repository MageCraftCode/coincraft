# ADR 0006 — Security defaults for backups and the database connection

New installs get encrypted database dumps and a TLS connection to PostgreSQL, both with post-quantum
protection. Existing installs keep working unchanged until their operator opts in.

## Context
Data copied today can be decrypted later by a quantum computer ("harvest now, decrypt later"). Two places
still hold or move the whole database in the clear: the `pg_dump` the deploy script writes, and the
connection between the backend and PostgreSQL. [ADR 0005](0005-outbound-tls-aws-lc-rs.md) covered outbound
TLS and left the database connection plain inside the compose network.

## Decision

### (a) Encrypted dumps
- Dumps are encrypted with `age` >= 1.3 using a native post-quantum hybrid recipient (`age-keygen -pq`,
  recipient prefix `age1pq1`). A non-post-quantum recipient is refused.
- The server holds only the public recipient (a one-line file in the stack secrets). The identity (private
  key) is generated or kept off the server and is used only to restore; deploy never reads it.
- age is installed as a pinned release (URL and SHA-256 documented); deploy stops before changing anything
  if `age --version` is below 1.3.0. Debian trixie ships 1.2.1, which is not enough.
- `pg_dump` is streamed into age (`pipefail`, no plaintext temp file) and published only after both succeed.
  If a recipient exists and the dump fails, deploy stops before switching services or migrating.

### (b) TLS to PostgreSQL, on by default for new installs
- New installs run PostgreSQL 18 with `ssl=on` and `ssl_groups` listing `X25519MLKEM768` first
  (PostgreSQL 17 rejects the hybrid group). Setup generates certificates with SAN `db`; the backend connects
  with `sslmode=verify-full` and the CA.
- The settings live in an overlay, `deploy/compose.secure.yml`, which new-install setup selects through
  `COMPOSE_FILE` in the stack `.env`.
- sqlx uses `tls-rustls-aws-lc-rs`, never `tls-rustls` (it pulls `ring`, banned by ADR 0005).

### (c) Existing installs and upgrade
- Upgrading changes nothing for an existing install: PostgreSQL 17, no TLS, the same `deploy/compose.yml`,
  plaintext dumps until a recipient exists (with a one-line warning).
- The PostgreSQL image of an existing volume is never changed. Moving from 17 to 18 is optional and
  documented as dump and restore into a new volume, keeping the old one for rollback; no `pg_upgrade`.

## Alternatives rejected
- Symmetric key on the server: whoever steals the server also gets the key.
- age 1.2 with X25519 recipients: not post-quantum.
- GnuPG or Sequoia: no stable native post-quantum recipient that we rely on.
- Column encryption: large change, does not protect the rest of the data or the dump, out of scope.

## Consequences
- Operators must keep the identity somewhere safe off the server; losing it makes encrypted dumps
  unrecoverable. The docs say so and require a tested restore.
- Restore is documented for both formats (encrypted and legacy plaintext).
- New installs depend on PostgreSQL 18 and generated certificates; existing installs do not, so the two
  setups diverge until the operator migrates.
- `prefer` and `require` in sqlx do not verify certificates; only `verify-ca` and `verify-full` do, and
  `PGSSLMODE` in the environment changes the default. The docs state this.
- Verified in disposable containers: PostgreSQL 17 rejects the hybrid group ("unrecognized curve name"), and
  PostgreSQL 18 negotiates `X25519MLKEM768` with an OpenSSL client. Confirmed in implementation: the sqlx
  client (rustls on aws-lc-rs) connects to a server restricted to that group, so it offers it, and its
  `sslrootcert` CA verifies with `verify-full` next to the built-in public roots (`deploy/test-db-tls.sh`).
- The overlay's `hba_file` allows TCP only with `hostssl` (the image's default rule also accepts plaintext); the local socket stays trusted inside the container.
- The secure overlay copies the server key to a tmpfs owned by the `postgres` user at container start,
  because PostgreSQL rejects a group- or world-readable key it does not own and the secret keeps the host
  owner. The CA key is used once by `deploy/setup-db-tls.sh` and deleted; certificates last ten years and
  are replaced with `--certs-only`.
- Out of scope: post-quantum certificates and signatures, disk encryption (recommended only), encrypting
  the live database.
