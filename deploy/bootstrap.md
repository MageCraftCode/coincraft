> **Maintainer's homelab example.** Generic self-hosting guide: `docs/book/src/install.md`. This file records one specific host (fixed IPs, local proxy and tunnel) and is not the recommended setup.

# CoinCraft first run

Files: `Dockerfile` (build from the repo root), `compose.yml`, `secrets.example/` (names only).
Stack dir in production: a directory holding compose.yml, `.env` and `secrets/`. Run every command there.

## 1. Image
`docker build -f deploy/Dockerfile --build-arg COINCRAFT_COMMIT=$(git describe --always --dirty) -t coincraft:latest .` from the repo root. The build reads the
committed `backend/.sqlx` (no database needed); `just sqlx-prepare` refreshes it when a query changes.

## 2. Secrets (new values, never the dev ones)
`cp -r secrets.example secrets && chmod 700 secrets`, then fill each file (no trailing text):

    printf '1:%s\n' "$(openssl rand -base64 32)" > secrets/coincraft_kek
    openssl rand -base64 48 > secrets/coincraft_pepper
    openssl rand -hex 24 > secrets/coincraft_db_owner_password
    openssl rand -hex 24 > secrets/coincraft_db_app_password
    chmod 644 secrets/*   # the container user (uid 10001) must read them; the 700 directory is the guard
    # `secrets/` must be owned by the deploy user, mode 700, on a non-shared host path

Copy `coincraft_kek` and `coincraft_pepper` to the password manager now. Losing the KEK makes every
stored third-party credential unrecoverable; never keep it next to DB dumps.

For encrypted deploy backups, follow [Encrypted database backups](../docs/book/src/install.md#encrypted-database-backups).
Generate and store the private identity off the server. Put only the public recipient in `secrets/`.

## 3. Database and migrations
    docker compose up -d db --wait
    docker compose run --rm migrate

`migrate` runs all migrations as the owner role `coincraft_owner` (the cluster superuser of the
`postgres:17` image: 0003/0005/0014 create the BYPASSRLS helper role) and then sets the password of
`coincraft_app` from its secret. One owner runs every migration (0014's default privileges bind to it).
Re-run it after each upgrade. A fresh cluster also gets the legacy `pwallet_app`/`pwallet_rls`
roles from 0003/0005; they hold no privilege after 0014, so they can be ignored (dropping them is optional tidying).

## 4. Start and first admin
    docker compose up -d app --wait
    curl -fsS http://127.0.0.1:8095/api/health          # {"status":"ok","db":"ok"}
    docker compose run --rm -T app coincraft-cli create-admin --email you@example.org < admin_password_file

The password goes in on stdin (first line); the app container never sees the owner password.

## 5. Proxies
The maintainer's own setup joins `coincraft_edge` and `coincraft_tunnel` from a Caddy and a cloudflared container, pinned to `172.30.60.250` and `172.30.61.250` (the defaults). For any other setup follow the proxy section of `docs/book/src/install.md`.

## Backup and restore (tested 2026-11-05 on a scratch stack)
For `db.dump.age` deploy backups, follow the decryption steps in [Operations](../docs/book/src/operations.md#restore).

Backup: `docker compose exec -T db pg_dump -U coincraft_owner -Fc coincraft > db.dump` and
`docker run --rm --user root -v coincraft_attachments:/d:ro --entrypoint tar coincraft:latest -C /d -cpf - . > att.tar`.
Restore on an empty stack: `docker compose down -v` (only for a scratch/rebuild), `up -d db --wait`,
`run --rm migrate` (recreates the cluster roles), then
`docker compose exec -T db pg_restore -U coincraft_owner -d coincraft --clean --if-exists --exit-on-error < db.dump`,
`docker compose create app`, then extract into the attachments volume as root (`-p` keeps uid 10001):
`docker run --rm --user root -i -v coincraft_attachments:/d --entrypoint tar coincraft:latest -C /d -xpf - < att.tar`,
then `up -d app --wait`. Check: the same KEK decrypts stored
secrets (`GET /api/push/key` returns the same key as before) and an attachment downloads intact.
