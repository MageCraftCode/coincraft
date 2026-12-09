# Operations

All commands run in the stack directory (where `compose.yml` and `secrets/` live).

## Health and logs
```sh
curl -fsS http://127.0.0.1:8095/api/health     # 200 {"status":"ok","db":"ok","version":"0.1.0"}; 503 when the database is unreachable
docker compose ps                              # the app container has a built-in healthcheck
docker compose logs -f app                     # plain-text logs; no metrics endpoint
```
Logs carry ids and error codes, never secrets, prompts or mail content. The level defaults to `info`; set `RUST_LOG` in `.env` (for example `warn`) to change it, see [Configuration](configuration.md). Docker's default `json-file` logs grow without bound: set `logging: {driver: json-file, options: {max-size: 10m, max-file: "5"}}` on the services or in `/etc/docker/daemon.json`. Point any uptime monitor at `/api/health` (it returns 503 when the database is down).
Security-relevant events (password reset links, resets) write one `audit:` line with ids only, no addresses or secrets: `docker compose logs app | grep audit:`.
Background jobs (attachment and export sweeps, FX rates, notifications, bank-mail polling every 5 minutes) run inside the app.

### Check the running version
`version` in `/api/health` (public) identifies the release. The build commit (`git describe --always --dirty`, passed as the `COINCRAFT_COMMIT` build argument, `dev` when the image was built without it) is shown only to signed-in users, at the bottom of Settings, together with the version. Compare `commit` with your rollback tags after an upgrade.

### Connection diagnostics
Settings → Administration → Connection diagnostics (admin only) shows the client IP the app derived for your request, the raw peer address, whether `TRUST_PROXY` is on, which trusted proxy range the peer matched, and whether `/mcp` would be refused for the request. Open it through your normal URL: if the client IP equals the proxy's address, or the peer matches no proxy, the CIDR settings in [Install](install.md#client-ip-and-rate-limiting) do not match. No secrets are shown.

## Backups
Replace `coincraft` in volume names with your `COINCRAFT_PROJECT`, and `coincraft:latest` with your `COINCRAFT_IMAGE`.

What to back up:
1. **Database**: `just deploy` saves a pre-upgrade dump. For scheduled dumps, use the example below.
2. **Attachments volume**:
   `docker run --rm --user root -v coincraft_attachments:/d:ro --entrypoint tar coincraft:latest -C /d -cpf - . > att.tar`
3. **Secrets** (`coincraft_kek`, `coincraft_pepper`, and the two DB passwords) plus your `.env`, `compose.yml`, and
   `secrets/coincraft_backup_recipient` if configured, stored
   **separately** from 1 and 2 (for example in a password manager). Without the KEK the stored credentials (mail app
   passwords, SMTP/Telegram/LLM keys, the Web Push key and the two-factor seeds) are lost; without the pepper nobody can log in. The DB passwords
   are regenerable: `migrate` sets the app role password from its secret, but the owner password must match the one
   the database volume was initialised with.

Keep the private backup identity off the server and separate from the dumps. The public recipient
can encrypt future dumps. Recovery requires the matching private identity.

Dump and tarball are taken at slightly different moments; a receipt uploaded in between may be in only one of them.
For a quiet snapshot, run `docker compose stop app` first. Schedule it (cron or a systemd timer), copy the result off
the host (restic, borg, rsync) and keep several generations off the host. The example script below keeps only the last 30 days on this machine; your off-host tool (restic, borg) is where longer retention, such as monthly copies for a year, belongs.
Record the image tag and commit with every backup (the script below does): after a disaster you must rebuild the image that made the dump, and the app itself cannot tell you its version. `db.dump.age` is encrypted. Treat `db.dump` and `att.tar` as plaintext and encrypt off-host copies (restic and borg do this). Use disk encryption on the host to protect the database, attachments, and locally stored keys and backups at rest. Example cron script (adjust the volume and image names to yours):
```sh
#!/usr/bin/env bash
set -euo pipefail
umask 077
cd ~/coincraft-stack; d=$HOME/backups/$(date +%F); mkdir -p "$d"
docker compose images app > "$d/image.txt"   # which image wrote this dump: needed to restore it
(cd ~/src/coincraft && git rev-parse HEAD && git describe --tags --always) > "$d/revision.txt"   # the commit to rebuild that image from
recipient_file=secrets/coincraft_backup_recipient
dump=db.dump
test -x secrets
if [ -e secrets/coincraft_backup_identity ] || [ -L secrets/coincraft_backup_identity ]; then
    echo 'Move the private backup identity off the server and configure a post-quantum public recipient.' >&2
    exit 1
fi
if [ -e "$recipient_file" ] || [ -L "$recipient_file" ]; then
    test -f "$recipient_file"
    mapfile -t recipients < "$recipient_file"
    test "${#recipients[@]}" -eq 1
    [[ ${recipients[0]} =~ ^age1pq1[0-9a-z]+$ ]]
    recipient=${recipients[0]}
    dump=db.dump.age
fi
partial=$(mktemp "$d/.db.dump.XXXXXXXX")
trap 'rm -f "$partial"' EXIT
if [ "$dump" = db.dump.age ]; then
    docker compose exec -T db pg_dump -U coincraft_owner -Fc coincraft | age -r "$recipient" > "$partial"
else
    docker compose exec -T db pg_dump -U coincraft_owner -Fc coincraft > "$partial"
fi
mv "$partial" "$d/$dump"
docker run --rm --user root -v coincraft_attachments:/d:ro --entrypoint tar coincraft:latest -C /d -cpf - . > "$d/att.tar"
find "$HOME/backups" -mindepth 1 -maxdepth 1 -mtime +30 -exec rm -rf {} +
```

## Restore
One sequence covers a new host, an empty stack, recovery from corruption and a rollback after a bad upgrade. The rule behind it: **restore a dump with the same image version that made it, then upgrade.** A dump carries the schema of the version that wrote it (and its list of applied migrations), and `migrate` brings an older schema forward but cannot undo a newer one: a database that already holds tables from a newer version cannot take an older dump on top of it. So the restore goes into an empty database, and `migrate` runs twice, once with the old image (it creates the cluster roles and the old schema, which the restore then replaces) and once with the new one.

Before you start: note which image made the dump (`docker compose images app` at backup time; write it next to the dump, as the script above does) and have that image: build it from the matching tag (`git checkout v0.1.0`, [Install](install.md#upgrades)). Put the original `secrets/` in place **before** the first start (same secrets as when the backup was taken).

For `db.dump.age`, install the [verified age release](install.md#encrypted-database-backups) on the
recovery host and retrieve the matching private identity from off-server storage for this restore.
Remove any temporary local copy of the identity after the restore. In this Bash session set
`BACKUP_DUMP` to the encrypted dump and `BACKUP_IDENTITY` to the identity file. The commands
authenticate and decrypt the entire archive before stopping the
app or dropping the database. Use a private temporary directory on an encrypted filesystem by
setting `TMPDIR` if needed. For a legacy `db.dump`, set only `BACKUP_DUMP` or put `db.dump` in the
current directory. Set `BACKUP_ATTACHMENTS` to the matching `att.tar` if you want to restore the
attachments too. Leave it unset for a database-only deploy backup.
```sh
export COINCRAFT_IMAGE=coincraft:v0.1.0      # the image that made db.dump; this shell only
(
set -e
dump=${BACKUP_DUMP:-db.dump}
if [[ $dump = *.age ]]; then
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    (umask 077; age -d -i "${BACKUP_IDENTITY:?Set BACKUP_IDENTITY to your saved identity file}" -- "$dump" > "$scratch/db.dump")
    dump=$scratch/db.dump
fi
test -s "$dump"
if [ -n "${BACKUP_ATTACHMENTS:-}" ]; then
    test -s "$BACKUP_ATTACHMENTS"
fi
docker compose stop app
docker compose up -d db --wait
# only on a database that already has data (in place, or a rollback); skip on a brand new volume:
docker compose exec -T db psql -U coincraft_owner -d postgres -c 'DROP DATABASE coincraft' -c 'CREATE DATABASE coincraft'
docker compose run --rm migrate         # old image: creates the roles and the old schema
docker compose exec -T db pg_restore -U coincraft_owner -d coincraft --clean --if-exists --exit-on-error < "$dump"
if [ -n "${BACKUP_ATTACHMENTS:-}" ]; then
    docker compose create app
    docker run --rm --user root -v coincraft_attachments:/d --entrypoint sh "$COINCRAFT_IMAGE" -c 'find /d -mindepth 1 -delete'
    docker run --rm --user root -i -v coincraft_attachments:/d --entrypoint tar "$COINCRAFT_IMAGE" -C /d -xpf - < "$BACKUP_ATTACHMENTS"
fi
)
```
Then, to end on the newest version (a new host, or recovery from corruption): `export COINCRAFT_IMAGE=coincraft:latest` (or your newest tag), `docker compose run --rm migrate` (it applies the migrations the dump predates and does nothing if there are none), then `docker compose up -d app --wait`. To **roll back** instead, stay on the old image: `docker compose up -d app --wait`, and set `COINCRAFT_IMAGE` in `.env` to that tag so it stays ([Install](install.md#upgrades)).

**A restore returns the data to the moment of the dump: every entry made since is lost**, in a rollback too. Export or note what you need first (the app can still run on the new version while you do).

What has and has not been tried: the new-host path with the same image for dump and restore was rehearsed on a scratch stack (2026-11-05); the in-place variant (`DROP DATABASE` first), the second `migrate` after a restore of an older dump and a full rollback are derived from how `migrate` works (it applies the pending migrations recorded in the database) and have **not** been rehearsed end to end. Do it once on a scratch stack before you depend on it: to rehearse, use a second stack directory with another `COINCRAFT_PROJECT` (separate volumes), a different `COINCRAFT_PUBLISH` port, and different `COINCRAFT_EDGE_NET`/`COINCRAFT_TUNNEL_NET` names and subnets (the networks are not per project); `docker compose down -v` there wipes its volumes.
Check afterwards: you can sign in, an attachment downloads intact, and, while signed in, opening `https://coincraft.example.com/api/push/key` in the browser returns the same key as before (proves the KEK matches).

From the repository root, `just test-backup` (or `bash deploy/test-backup.sh`) verifies the encrypted dump and restore
using `age` and a disposable PostgreSQL 17 container. `just test-db-tls` runs the database TLS tests (disposable PostgreSQL 17 and 18 containers on ports 45100-45999, plus a full fresh install and an existing-style stack; needs Docker, `jq` and `unshare`).

## Moving to PostgreSQL 18 and TLS (optional)
An existing install keeps PostgreSQL 17 and its plain internal connection after every upgrade; nothing here is required. To move to the secure setup of a new install, dump the old database and restore it into a **new** volume of a **new** project. Never point PostgreSQL 18 at the 17 volume and never use `pg_upgrade`: the old volume stays untouched, which is your rollback. This is derived from the [Restore](#restore) procedure and has not been rehearsed end to end on a production-sized database: rehearse it on a scratch stack first.

1. In the old stack directory: `docker compose exec -T db pg_dump -U coincraft_owner -Fc coincraft > ~/db17.dump` (and make your usual [backup](#backups)). Then `docker compose down` (no `-v`): it removes the containers and networks but keeps the volumes `coincraft_pgdata` and `coincraft_attachments`.
2. Make a new stack directory as in [Install](install.md#2-make-a-stack-directory): copy `compose.yml` and `.env`, copy `secrets/` from the old stack (same KEK and pepper), and set `COINCRAFT_PROJECT=coincraft18` in the new `.env` (new volumes). Run `deploy/setup-db-tls.sh <new stack dir>`.
3. In the new directory, with the same app image that made the dump (`export COINCRAFT_IMAGE=...`): `docker compose up -d db --wait`, `docker compose run --rm migrate`, then `docker compose exec -T db pg_restore -U coincraft_owner -d coincraft --clean --if-exists --exit-on-error < ~/db17.dump`. Copy the attachments: `docker compose create app`, then `docker run --rm --user root -v coincraft_attachments:/from:ro -v coincraft18_attachments:/to --entrypoint cp "$COINCRAFT_IMAGE" -a /from/. /to/`.
4. Move to the newest image if you are not on it (`docker compose run --rm migrate`) and `docker compose up -d app --wait`. Check as in Restore (sign in, an attachment, the push key).
5. **Rollback**: `docker compose down` in the new directory, then `docker compose up -d` in the old one. Entries made on 18 after the move are not in the old volume. Delete the old volumes only after you trust the new setup and a restore test.

Dumps made by `pg_dump` from 18 restore into 18 only: keep the PostgreSQL version of a dump in mind when you restore after a rollback.

## Upgrades and migrations
See [Install](install.md#upgrades): back up, build, `docker compose run --rm migrate`, `docker compose up -d app`.
Run `migrate` after every upgrade; it is idempotent. `just deploy` does the whole sequence, with a fresh dump and an automatic rollback when no migration ran (see Install).
See the [Changelog](changelog.md) for what changed in each release.

## Key rotation
KEK (key-encryption key: the file `coincraft_kek`, versioned). The app must be running for step 3.
1. Append a new line to `secrets/coincraft_kek`, keeping the old one (use the next integer):
   `printf '2:%s\n' "$(openssl rand -base64 32)" >> secrets/coincraft_kek`
2. `docker compose up -d --force-recreate app` (new secrets are wrapped with the new version).
3. `docker compose exec -T app coincraft-cli rotate-kek` prints `re-wrapped N secrets`; the data ciphertext is untouched.
4. Verify: `docker compose exec -T db psql -U coincraft_owner coincraft -c "SELECT key_version, count(*) FROM secret GROUP BY 1"` shows only the new version, and credentials still work (Settings, test buttons). Then remove the old line and recreate the app. (`secret` is the table that holds every encrypted credential.)

**Lost KEK** (no backup of `coincraft_kek`): everything the KEK protects is unrecoverable: mail app passwords, SMTP, Telegram, import and FX tokens, LLM keys, the Web Push signing key and every two-factor seed. Passwords (hashed with the pepper) and the whole ledger (entries, accounts, budgets) are not encrypted with it and are unaffected. Users with two-factor on cannot sign in, because sign-in reads the seed first and it cannot be decrypted; recovery codes do not help, so run `coincraft-cli disable-totp` for each of those users (it decrypts nothing), or let the clean-up below delete the seeds. Recovery, untested, so rehearse on a scratch stack: write a new KEK file (`printf '1:%s\n' "$(openssl rand -base64 32)" > secrets/coincraft_kek`), then as the owner role run `docker compose exec -T db psql -U coincraft_owner coincraft -c 'DELETE FROM secret;'` (the old rows can never be read), restart the app, and have users re-enter their credentials and set up two-factor again. Two-factor is on exactly when a user has a `totp_seed` row in `secret`, so after that statement everyone signs in with the password alone; leftover recovery codes are harmless. The Web Push signing key is generated again on first use, so every browser push subscription stops working until its owner re-enables push in Settings, Notifications. Mail polling and the other channels stay paused or unconfigured until their credentials are re-entered. Check `docker compose logs app` for the app's complaint if it does not start.

Keep each retired KEK line with the backups it protects: a backup taken before a rotation still needs the version it was written with, so store the full `coincraft_kek` file with every backup set and do not delete old lines from your offline copies.

Pepper: do not rotate. It is part of every password hash; changing it invalidates all passwords. If it is lost, nobody can sign in with the old passwords; give the app a new pepper file and set each user's password again with `coincraft-cli reset-password` (their data and two-factor are untouched).
Database passwords (roles `coincraft_owner` and `coincraft_app`; values must be hex, from `openssl rand -hex 24`):
- **App role**: write the new value to `secrets/coincraft_db_app_password`, run `docker compose run --rm migrate` (it sets the role's password from that file), then `docker compose up -d --force-recreate app`.
- **Owner role**, in this order: `NEW=$(openssl rand -hex 24)`; `docker compose exec -T db psql -U coincraft_owner -d coincraft -c "ALTER ROLE coincraft_owner PASSWORD '$NEW'"`; then `printf '%s\n' "$NEW" > secrets/coincraft_db_owner_password`; then `docker compose run --rm migrate` to confirm. Changing the file first makes `migrate` fail, because the database still holds the old password.

## Password reset and lockouts
There is no reset email. A reset revokes every session and API token of the user and keeps two-factor
authentication as it is (the user still needs their authenticator or a recovery code). It also clears the
user's login lockout. Two ways to reset:
- **Admin link** (a user forgot the password): Settings, Administration, Users, "Reset password" on the user's row.
  The page shows a link valid for 24 hours and for one use; copy it and send it to the user yourself. Creating a new
  link voids the previous one. The user opens it, chooses a new password (12+ characters, zxcvbn 3+), is taken to
  sign in, and gets a notification "Your password was reset". Wrong, used or expired links all show the same error,
  and repeated wrong tries from one IP are throttled. The log gets one `audit:` line with ids only.
- **Command line** (a locked-out admin, or any user; works with the app stopped, needs the database up): pipe the new password on stdin; a terminal is refused.
  ```sh
  read -rsp 'New password: ' PW; echo      # bash
  printf '%s\n' "$PW" | docker compose run --rm -T app coincraft-cli reset-password --email admin@example.com
  unset PW
  ```

Other cases:
- A signed-in user changes their own password in Settings, Profile.
- **Lost authenticator, still have a recovery code**: sign in with one of the 10 recovery codes, then turn two-factor off or set it up again in Settings, Security. Turning it off needs a code too and spends a recovery code, so if signing in used your last one, the operator path below applies.
- **Lost authenticator and recovery codes**: a password reset keeps two-factor, so use the operator command. It never decrypts anything, so it works with a lost KEK too (give the app any valid KEK file first, as in Lost KEK below):
  ```sh
  docker compose run --rm app coincraft-cli disable-totp user@example.com
  ```
  It asks you to type the email again to confirm; an unknown email or a mismatch is refused with one generic message (pipe the email on stdin and add `-T` to script it). In one transaction it deletes the user's two-factor seed and recovery codes, revokes their sessions and API tokens, clears their login and two-factor lockout, and notifies them in the app and on their enabled notification channels such as email (no secrets in the text). A user without two-factor is left unchanged. Afterwards they sign in with the password alone and can enable two-factor again. Anyone who can run it has server access, so only the operator should.
- **Second admin**: an admin cannot reset their own account in the UI. Create another admin with `coincraft-cli create-admin --email other@example.com` (same stdin password rule); invitations only create regular users. Keep one spare admin so a lost password is a button press instead of a command.
- **Login lockout**: after 5 wrong passwords for an account, or 20 from one IP, within an hour (the IP count uses the real client address only when proxy trust is set up, see [Install](install.md#client-ip-and-rate-limiting)), sign-in is refused for 30 seconds, doubling with each further failure up to 15 minutes. It clears by itself, or when the account's password is reset; restarting the app does not clear it.
- Do not delete and re-invite an account: that creates a new, empty user.

## Command-line tools
`coincraft-cli` is in the app image; run it as `docker compose exec -T app coincraft-cli <command>` (use `run --rm -T app` when the app is stopped). Commands that read a password take it on stdin, never as an argument.

| Command | Does |
|---|---|
| `create-admin --email E [--if-missing]` | Creates an admin (password on stdin). |
| `reset-password --email E` | Sets a new password and revokes sessions and API tokens (password on stdin); two-factor stays. |
| `clear-deleted-oidc-identity --issuer URL` | Clears the retained record for one deleted linked identity (subject on stdin). See [Allow a deleted OIDC identity to link again](#allow-a-deleted-oidc-identity-to-link-again). |
| `rotate-kek` | Re-wraps every stored credential with the newest key version, see [Key rotation](#key-rotation). |
| `fx-fetch` | Fetches exchange rates now from the configured source, the same job that runs hourly. |
| `fx-probe CODE...` | Looks up BCCR indicator codes with the stored token and prints `code`, name, and the latest date and value; the token is never printed. See below. |
| `disable-totp EMAIL` | Turns off a user's two-factor when they lost the authenticator and the recovery codes; works even with a lost KEK. See [Password reset and lockouts](#password-reset-and-lockouts). |
| `mail-capture`, `mail-census`, `mail-classify`, `mail-anonymize` | Contributor tools for bank-mail parsers: capture mail from your own Gmail, count it, run the parsers over it, scrub it into fixtures. See [Adding a bank parser](contributing-banks.md). |
| `migrate` | Runs the migrations; use `docker compose run --rm migrate`, see [Upgrades](#upgrades-and-migrations). |
| `openapi` | Prints the OpenAPI document (no database needed). |



### Allow a deleted OIDC identity to link again

Use this deployment-admin action after confirming that the person should be able to
use CoinCraft again. In your provider's admin tools, verify the person's assignment
to the CoinCraft client and look up the `sub` claim issued for that client. Use the
exact `iss` claim, including any trailing slash. Some providers issue a separate
subject per client, so get the one for CoinCraft.

```sh
read -rsp 'Provider subject: ' OIDC_SUBJECT; echo
printf '%s' "$OIDC_SUBJECT" | docker compose exec -T app \
  coincraft-cli clear-deleted-oidc-identity --issuer https://id.example.com/application/o/coincraft/
unset OIDC_SUBJECT
```

The command records a successful clearance in the activity log. The person can now
sign in to a local CoinCraft account and link the identity in Security settings. If
first-sign-in account creation is enabled, they can also create a fresh account
through the provider. Deleted account data remains deleted.

### Checking exchange-rate indicators
When rates look wrong or a currency is missing, ask the central bank directly. The BCCR token must already be saved (Administration, Exchange rates). Codes are digits only; `317` and `318` are the USD buy and sell rates:
```sh
docker compose exec -T app coincraft-cli fx-probe 317 318
# 317<TAB><indicator name as BCCR names it><TAB>2026-11-12 505.00
```
A code with nothing in the last week prints `no data`; a failure prints `error <code>` on that line and continues with the next code (at most 200 codes, 150 ms apart). Without a stored token the command stops with `no stored BCCR token`. Euro and the other reference currencies are described in [Administration](user-guide/admin.md).

## Troubleshooting
| Symptom | Cause and fix |
|---|---|
| App exits at start with `COINCRAFT_KEK_FILE (...)` or `COINCRAFT_PEPPER_FILE (...)` | File missing, unreadable by uid 10001 (`chmod 644`), malformed KEK line, or pepper under 32 bytes. |
| `relation "..." does not exist`, SQLSTATE `42P01`, or app refuses to start about the app role | Migrations not applied: `docker compose run --rm migrate`. |
| `migrate` fails with a password or permission error | Owner secret differs from the value the database holds. Do not delete the volume: the database container lets its own local `psql` in without a password, so set the stored password to the one in your file, then retry: ``docker compose exec -T db psql -U coincraft_owner -d coincraft -c "ALTER ROLE coincraft_owner PASSWORD '$(cat secrets/coincraft_db_owner_password)'"`` and `docker compose run --rm migrate` (the value must not contain a single quote). |
| 502 from the proxy | App not healthy (`docker compose ps`), or the proxy points at the wrong host/port (`COINCRAFT_PUBLISH`). |
| Everybody gets locked out together / throttling hits all users | The app does not trust your proxy, so all visitors share one IP. For a proxy on the host set `COINCRAFT_CADDY_CIDR` in `.env` to the Docker network gateway (for example `172.30.60.1/32`) and recreate the app; for a proxy container use `COINCRAFT_CADDY_IP` (see [Install](install.md#client-ip-and-rate-limiting)). |
| `503 server_busy` on login | Burst of password hashing; retry shortly. |
| Push notifications never arrive | Site not on https, `PUBLIC_URL` missing, or the browser subscription expired: re-enable in Settings, Notifications. iOS only supports push for an installed (home-screen) PWA. |
| Login works on localhost but not on a LAN IP or http address | Cookies are `Secure`: use https (see [Install](install.md#home-or-lan-only-setups-no-public-domain)). |
| Sign-in or any change answers with a bad-origin error | The proxy rewrites `Host`, or the page is reached under a different host name than the proxy forwards. Forward `Host` unchanged. |
| `up` fails with `bind: cannot assign requested address` or `address already in use` | `COINCRAFT_PUBLISH` names an IP this host lacks or a port in use. Use `127.0.0.1:8095` or a free port. |
| `Pool overlaps with other one on this address space` | The fixed `edge`/`tunnel` subnets clash with another network: change `COINCRAFT_EDGE_SUBNET` / `COINCRAFT_TUNNEL_SUBNET`. |
| Regenerated `secrets/` after a failed first start and `migrate`/db now rejects the password | Postgres stored the owner password when its volume was first created. Either restore the original secret, or set the stored password to the new file's value with the `ALTER ROLE` command of the row above (nothing is lost), or, on a fresh install only, `docker compose down -v` and start over. |
| Bank import shows a channel/source in error | Re-enter the mail app password; see [Bank-mail import](user-guide/bank-mail.md). |
