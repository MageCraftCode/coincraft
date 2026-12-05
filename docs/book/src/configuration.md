# Configuration

Settings live in `.env` (next to `compose.yml`) plus the Docker secret files. `.env.example` lists every variable.

## Settings in `.env`
`compose.yml` reads these from `.env` (next to it) and passes them into the containers. Every optional one defaults to empty or the value shown.

| Variable | Required | Default | Example / meaning |
|---|---|---|---|
| `COINCRAFT_PUBLIC_URL` | yes, in practice | empty | `https://coincraft.example.com`. Passed as `PUBLIC_URL`: used for links in notifications, and the Web Push `sub` claim. Set it to what users type. Invalid value stops startup. |
| `COINCRAFT_OIDC_ENABLED` | no | `0` | Set to `1` to offer [OpenID Connect sign-in](install.md#optional-openid-connect-sign-in). |
| `COINCRAFT_OIDC_ALLOW_PROVISIONING` | no | `0` | Set to `1` to allow account creation on first sign-in with an assigned provider identity and verified email. Existing links and explicit linking work with it off. |
| `COINCRAFT_OIDC_ISSUER` | with OIDC | empty | HTTPS issuer from the provider's discovery document. |
| `COINCRAFT_OIDC_ORIGIN` | with OIDC | empty | HTTPS origin users open for provider sign-in, such as `https://coincraft.example.com`. CoinCraft appends `/api/auth/oidc/callback`. |
| `COINCRAFT_OIDC_CLIENT_ID` | with OIDC | empty | Client ID assigned by the identity provider. |
| `COINCRAFT_OIDC_CA_FILE` | no | empty | Path inside the app container to a PEM bundle for a private identity-provider CA. |
| `COINCRAFT_PUBLISH` | no | `127.0.0.1:8095` | `host:port` published for the app (container port 8088). Keep loopback behind a proxy. |
| `COINCRAFT_IMAGE` | no | `coincraft:latest` | `coincraft:1a2b3c4` to pin a build. |
| `COINCRAFT_PROJECT` | no | `coincraft` | Compose project name; prefixes the volume names (`<project>_attachments`, `<project>_pgdata`). Network names are separate (`COINCRAFT_EDGE_NET`, `COINCRAFT_TUNNEL_NET`). |
| `COINCRAFT_TRUST_PROXY` | no | `1` | `0` trusts no forwarded address. Passed to the app as `TRUST_PROXY`; use the `COINCRAFT_` name in `.env`. |
| `COINCRAFT_CADDY_CIDR` | no | `<COINCRAFT_CADDY_IP>/32` | `172.30.60.1/32`. Peers the app believes for `X-Forwarded-For`; see [Install](install.md#client-ip-and-rate-limiting). Comma-separated list. |
| `COINCRAFT_TUNNEL_CIDR` | no | `<COINCRAFT_TUNNEL_IP>/32` | Peers believed for `CF-Connecting-IP` (a tunnel). Always read: `/mcp` answers 404 to peers in it, even with `TRUST_PROXY` off; unset = `/mcp` open to every peer. |
| `COINCRAFT_CADDY_IP`, `COINCRAFT_TUNNEL_IP` | no | `172.30.60.250`, `172.30.61.250` | Addresses a proxy/tunnel *container* is pinned to on the `edge`/`tunnel` networks. |
| `COINCRAFT_EDGE_NET`, `COINCRAFT_EDGE_SUBNET` | no | `coincraft_edge`, `172.30.60.0/24` | Name and subnet of the edge network. |
| `COINCRAFT_TUNNEL_NET`, `COINCRAFT_TUNNEL_SUBNET` | no | `coincraft_tunnel`, `172.30.61.0/24` | Name and subnet of the tunnel network. |
| `COINCRAFT_IMPORT_URL` | no | empty | Overrides the import provider's built-in API address (https, no query); for tests against a mock. Empty uses the built-in one. |
| `COINCRAFT_IMPORT_HELP_URL` | no | empty | Overrides the built-in page that explains how to create the provider's token. Shown to users as a link; invalid values are ignored. |
| `COINCRAFT_FX_HACIENDA_URL` | no | `https://api.hacienda.go.cr/indicadores/tc/euro` | Public Ministerio de Hacienda endpoint used for EUR/CRC when BCCR is not the rate source or has no euro rate for the day: `{"fecha":"YYYY-MM-DD","dolares":…,"colones":…}`; `colones` is stored as both buy and sell with source Hacienda. No token needed; the server must reach it over https. A failed fetch shows in Administration, Exchange rates, and alerts the admins like the BCCR one. |
| `RUST_LOG` | no | empty (= `info`) | Log filter in `tracing` syntax: a level (`warn`, `debug`) or per-target directives (`info,sqlx=warn`). Empty or invalid falls back to `info`. Logs go to stdout/stderr (`docker compose logs app`). |
| `COINCRAFT_NOTIFY_TICK_SECS` | no | `60` | Notification worker interval, 1 to 3600. |
| `COINCRAFT_FX_ALLOW_PRIVATE` | no | empty | `1` lets the FX/import client call http and internal hosts. Development only. |

## Fixed by the image and `compose.yml`
These are read by the app but are not meant to be changed in a standard install (compose relies on these defaults and hardcodes the owner user in the `db` service and its healthcheck). They are listed for completeness; to change one you must edit `compose.yml`.

| Variable | Default | Meaning |
|---|---|---|
| `DATABASE_URL` | `postgres://db/coincraft` | Host and database only; user and password come from the role name and password file below. Required. |
| `BIND` | `0.0.0.0:8088` in the image (`127.0.0.1:8088` for the bare binary) | Listen address. |
| `STATIC_DIR` | `/app/static` (`../frontend/build` bare) | Built frontend. |
| `COINCRAFT_ATTACHMENT_DIR` | `/data/attachments` | Receipt files (created mode 0700), on the `attachments` volume. |
| `COINCRAFT_KEK_FILE` / `COINCRAFT_PEPPER_FILE` | `/run/secrets/coincraft_kek` / `..._pepper` | Secret file paths. |
| `COINCRAFT_DB_APP_USER` / `COINCRAFT_DB_APP_PASSWORD_FILE` | `coincraft_app` / `/run/secrets/coincraft_db_app_password` | App database role. |
| `COINCRAFT_DB_OWNER_USER` / `COINCRAFT_DB_OWNER_PASSWORD_FILE` | `coincraft_owner` / `/run/secrets/coincraft_db_owner_password` | Owner role, used by `migrate` only (also hardcoded in the `db` service). |

Compose-only knobs: the database and app have `mem_limit` 1g and 512m, volumes are `pgdata` and `attachments`
(named `<COINCRAFT_PROJECT>_pgdata` and `_attachments`), Postgres is `postgres:17` with its default `en_US.utf8` locale.

Session lifetime (7 days idle, 30 days absolute), upload limits (10 MiB per file, 10 files per
entry) and the default timezone/currency are built in, not configurable.
Outgoing email (SMTP) is not instance-wide: each user configures it for their own notifications
([Set up email (SMTP)](user-guide/notifications.md#set-up-email-smtp)). There are no password-reset emails: an admin creates a reset link by hand.

## Docker secrets
Files in `./secrets`, declared in `compose.yml`, mounted at `/run/secrets/<name>`.

| Secret | Used by | Format | Generate |
|---|---|---|---|
| `coincraft_kek` | app | one `version:base64(32 bytes)` line per key; highest version encrypts, older only decrypt | `printf '1:%s\n' "$(openssl rand -base64 32)"` |
| `coincraft_pepper` | app | at least 32 bytes of text/random; surrounding whitespace trimmed | `openssl rand -base64 48` |
| `coincraft_db_owner_password` | db, migrate | any string | `openssl rand -hex 24` |
| `coincraft_db_app_password` | app, migrate | **hex only** (it is placed in SQL by `migrate`) | `openssl rand -hex 24` |

The optional `coincraft_oidc_client_secret` is supplied by the identity provider and
mounted only into the app. [OIDC setup](install.md#enable-oidc-in-coincraft).

Never change the pepper after users exist (every login password stops working) and never lose the
KEK (stored third-party credentials become unrecoverable). See [Security](security.md) and
[Operations](operations.md#key-rotation).
