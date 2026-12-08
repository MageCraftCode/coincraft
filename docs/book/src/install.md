# Install

One host, Docker Compose, one reverse proxy. Replace `example.com` with your own domain.

## 1. Get the source and build the image
```sh
mkdir -p ~/src && cd ~/src
git clone https://github.com/MageCraftCode/coincraft.git
cd coincraft
docker build -f deploy/Dockerfile --build-arg COINCRAFT_COMMIT=$(git describe --always --dirty) -t coincraft:latest -t coincraft:$(git describe --tags --always) .   # first build takes several minutes (Rust + Node)
```
No images are published: you build from source. A Rust release build is memory-hungry; no minimum has been measured, so on a small board expect it may run out of memory. If the server is small, build on another machine of the same CPU architecture and move the image: `docker save coincraft:latest | ssh user@server docker load`. The Dockerfile uses generic Debian/Rust/Node images; arm64 is untested. The build needs no database (it reads the committed `backend/.sqlx`). The extra tag is your rollback target for the first upgrade. Releases are git tags named `v<version>` (date-based, `v2026.12.0`), one per section of the [Changelog](changelog.md). `main` is the latest stable release; `release/*` branches are the version under test. To pin a version, run `git fetch --tags && git checkout v<version>` before the build (a detached HEAD is fine). See [Releases](releases.md). You need git, openssl, Docker with the Compose v2 plugin (a recent one: compose.yml uses nested `${A:-${B:-x}}` defaults) and a few GiB of free disk for the build. Commands in this guide assume bash (the `read -rsp` password prompts do not work in fish or zsh: run `bash` first, or write the password to a file with `openssl rand` / your editor and pipe it with `< file`, then delete the file).

## 2. Make a stack directory
The stack directory is separate from the clone (`~/src/coincraft`). Copy the deployment files into it and run every later `docker compose` command from there; secrets live only there, never in the clone:
```sh
mkdir -p ~/coincraft-stack
cp deploy/compose.yml ~/coincraft-stack/
cp .env.example ~/coincraft-stack/.env
cp -r deploy/secrets.example ~/coincraft-stack/secrets
cd ~/coincraft-stack
```
Edit `.env` (see [Configuration](configuration.md)): set `COINCRAFT_PUBLIC_URL` to the https address users will type (required for a working install, push and links). The default `COINCRAFT_PUBLISH=127.0.0.1:8095` is right when a proxy runs on the same host.

Every later `docker compose` command assumes this directory.

## 3. Secrets
Four files in `./secrets`, with no trailing text. The copied files are empty placeholders; the commands below overwrite them:
```sh
chmod 700 secrets
printf '1:%s\n' "$(openssl rand -base64 32)" > secrets/coincraft_kek
openssl rand -base64 48 > secrets/coincraft_pepper
openssl rand -hex 24 > secrets/coincraft_db_owner_password
openssl rand -hex 24 > secrets/coincraft_db_app_password
chmod 644 secrets/*
wc -c secrets/*     # every file must be non-empty
```
The container user (uid 10001) must read these files, so they are mode 644 inside a 700 directory
owned by you (each file is bind-mounted on its own, so the directory mode does not hide it from the container); keep the directory on a non-shared host path. Rootless Docker and Docker Desktop map
uids differently: if the app logs that it cannot read a secret, adjust ownership/mode for your setup.

**Copy `coincraft_kek` and `coincraft_pepper` to a password manager now**, and never keep them next
to database dumps. See [Security](security.md).

### Encrypted database backups

Install the verified release below on the deploy host and on the separate machine you trust to
generate and store the backup key. CoinCraft requires `age` 1.3.0 or newer for post-quantum backups.
This example installs the pinned [age v1.4.0 release](https://github.com/FiloSottile/age/releases/tag/v1.4.0)
for Linux on x86-64 or ARM64. It verifies the archive before extracting or installing it.
```sh
(
set -eu
case $(uname -m) in
    x86_64) arch=amd64; checksum=63d2f666efd5456eff86c956449ecb322f2b6eb6c5a5af4714ebb318650867cd ;;
    aarch64) arch=arm64; checksum=2d6f8a8c3eb30f365103993601a71fce71e57eeccf6a4c43c42192f899eab436 ;;
    *) echo 'Use the matching asset from the age v1.4.0 release.' >&2; exit 1 ;;
esac
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
archive=age-v1.4.0-linux-$arch.tar.gz
curl --fail --location --output "$archive" "https://github.com/FiloSottile/age/releases/download/v1.4.0/$archive"
printf '%s  %s\n' "$checksum" "$archive" | sha256sum -c -
tar -xzf "$archive"
sudo install -m 0755 age/age age/age-keygen /usr/local/bin/
)
```

On the separate machine, generate the post-quantum identity and write its single-line public
recipient. Run these commands only when provisioning a new key.
```sh
umask 077
age-keygen -pq -o coincraft_backup_identity &&
    age-keygen -y coincraft_backup_identity > coincraft_backup_recipient
```
Copy only `coincraft_backup_recipient` to `<stack>/secrets/coincraft_backup_recipient` on the deploy
host. Its one line starts with `age1pq1`. Keep `coincraft_backup_identity` off the server and separate
from the dumps, for example in a password manager. Use it only to restore, and retain it for as long
as you keep any dump encrypted with it. See [Backups](operations.md#backups) for recovery and disk
encryption guidance.

### Encrypted database connection (new installs, recommended)

New installs run PostgreSQL 18 with TLS, the hybrid post-quantum key exchange `X25519MLKEM768` and a backend that verifies the server certificate ([ADR 0006](https://github.com/MageCraftCode/coincraft/blob/main/docs/adr/0006-security-defaults.md)). Do this once, **before the first `docker compose up`** (the script asks Compose for the project name, so `.env`, `COMPOSE_PROJECT_NAME` and `COINCRAFT_PROJECT` all count; if you use `docker compose -p NAME`, set `COMPOSE_PROJECT_NAME` for the script instead. It refuses when a `pgdata` volume of that project exists, and when Docker cannot be queried, so it cannot switch the image of existing data. It needs `jq`):
```sh
~/src/coincraft/deploy/setup-db-tls.sh ~/coincraft-stack
```
It generates a CA and a server certificate with the name `db` (valid ten years), writes them to `secrets/` (`coincraft_db_ca`, `coincraft_db_tls_cert`, `coincraft_db_tls_key`, the key mode 600), copies `compose.secure.yml` next to `compose.yml` and adds `COMPOSE_FILE=compose.yml:compose.secure.yml` to `.env`. The CA key exists only for the length of the script, in a RAM-backed directory (`/dev/shm` or `XDG_RUNTIME_DIR`; the script stops if there is none), and is deleted: it is not kept on the host (a SIGKILL during the script can leave it in that RAM directory until reboot). The PostgreSQL 18 server accepts TCP connections only over TLS (`hostssl`): a plaintext client is rejected. Every `docker compose` command then uses PostgreSQL 18 (data in the new volume `pgdata18`), `ssl=on`, TLS 1.3 and `sslmode=verify-full` with that CA. Skip it and you get the previous setup (PostgreSQL 17, plain connection inside the compose network). The certificates expire after ten years and nothing warns you (check with `openssl x509 -enddate -noout -in secrets/coincraft_db_tls_cert`). To replace expiring or leaked certificates: `deploy/setup-db-tls.sh --certs-only ~/coincraft-stack`, then `docker compose restart db app`. [Security](security.md#database-connection) explains the `sslmode` values. An existing install can move to this setup optionally: [Operations](operations.md#moving-to-postgresql-18-and-tls-optional).

## 4. Database and migrations
```sh
docker compose up -d db --wait
docker compose run --rm migrate
```
`migrate` connects as the owner role `coincraft_owner`, runs every migration and sets the password
of the low-privilege role `coincraft_app` from its secret. The app only ever connects as
`coincraft_app` (row-level security applies to it) and never sees the owner password.

The bundled Postgres uses the image's default `en_US.utf8` locale; the app relies on it for case
folding of accented capitals, so never use a `C` locale.

An external or managed Postgres is not a tested setup: migrations create roles (including a
BYPASSRLS helper role), so the owner must be a superuser-equivalent. The supported path is the
bundled PostgreSQL (18 with the TLS overlay above, 17 without it).

A fresh database also receives two unused roles from early migrations (their names start with the project's old working name). They hold no privileges; ignore them.

## 5. Start and create the first admin
```sh
docker compose up -d app --wait
curl -fsS http://127.0.0.1:8095/api/health        # use your COINCRAFT_PUBLISH value; {"status":"ok","db":"ok"}
read -rsp 'Admin password: ' PW; echo
printf '%s\n' "$PW" | docker compose run --rm -T app coincraft-cli create-admin --email admin@example.com
unset PW
```
The password is read from stdin (first line); a terminal on stdin is refused. Policy: at least 12
characters and a zxcvbn score of 3 or more. `--if-missing` makes the command idempotent.

If the first `up` failed after the database was created, remember that the owner password is fixed
when Postgres first initialises its volume: regenerating `secrets/` afterwards does not change it
(see [Operations](operations.md#troubleshooting), which also shows how to set the stored password to the new file's value without losing data); on a fresh install you can instead run `docker compose down -v` and start again.

### If the first run fails
| Symptom | Look at | Common cause and safe retry |
|---|---|---|
| `up` reports `app` unhealthy | `docker compose logs app` | The log names the cause: unreadable or malformed secret file (`COINCRAFT_KEK_FILE (...)`), migrations not applied (run `migrate`, then `docker compose up -d app`), or the database not ready. Fix, then re-run `up -d app`; repeating is safe. |
| `migrate` fails with `owner login failed` | the message, `docker compose logs db` | The owner password in `secrets/` differs from the one the database volume was created with. Restore the original file; on a fresh install only, `docker compose down -v` and start over. `migrate` is safe to re-run. |
| `migrate` fails with `migrations failed` | the printed error | Fix the cause and re-run. Report it with the error if it persists. |
| `create-admin` says `stdin is a terminal` | | Pipe the password in, as shown. |
| `create-admin` rejects the password | the printed code | Use 12+ characters that are hard to guess (zxcvbn 3+). Nothing was created: retry. |
| `create-admin` cannot reach the database or the app role | `docker compose ps`, `logs app` | Same causes as an unhealthy app (run `migrate`, check secrets). Retry; `--if-missing` makes repeats harmless. |

## 6. Reverse proxy with HTTPS
The app speaks plain HTTP on the published port (default `127.0.0.1:8095`) and serves both the API and
the UI. Use HTTPS: session cookies are `Secure`, so **sign-in fails over plain http** except on
`localhost`; PWA install and Web Push also need https. Keep `COINCRAFT_PUBLISH` on loopback and put a proxy in front.

### Mandatory check after the proxy is live
Do these two checks from a machine **outside** your network (a phone on mobile data is enough) before you tell anyone the address:
```sh
curl -sS -o /dev/null -w '%{http_code}\n' https://coincraft.example.com/api/health   # expect 200
curl -sS -o /dev/null -w '%{http_code}\n' https://coincraft.example.com/mcp          # expect 404
```
Anything but `404` on `/mcp` means the agent endpoint is reachable from the internet: fix the proxy block below before going on. Also try `/mcp/` and `//mcp` with the same `curl`; proxies normalise paths differently and this documentation has not tested every variant. Then do [Client IP and rate limiting](#client-ip-and-rate-limiting) **before** public use: until the trusted proxy is set, every visitor shares one sign-in throttle bucket, so one attacker could lock everyone's logins.

### Caddy
```caddyfile
coincraft.example.com {
    encode zstd gzip
    @mcp path /mcp*          # keep the agent endpoint off the internet
    respond @mcp 404
    reverse_proxy 127.0.0.1:8095
}
```
Caddy gets the certificate automatically and appends the visitor to `X-Forwarded-For`.
Caddy 2.10 and later also offers the hybrid post-quantum key exchange `X25519MLKEM768` to browsers by default (see its 2.10.0 release notes), so the proxy side of the connection needs no setting; on older Caddy, or on nginx, check your TLS library's documentation. CoinCraft's own outbound connections offer it too ([ADR 0005](https://github.com/MageCraftCode/coincraft/blob/main/docs/adr/0005-outbound-tls-aws-lc-rs.md)).

### nginx
```nginx
server {
    listen 80;
    server_name coincraft.example.com;
    return 301 https://$host$request_uri;
}
server {
    listen 443 ssl;
    server_name coincraft.example.com;
    ssl_certificate     /etc/letsencrypt/live/coincraft.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/coincraft.example.com/privkey.pem;
    client_max_body_size 12m;   # attachments are limited to 10 MiB
    location /mcp { return 404; }   # keep the agent endpoint off the internet
    location / {
        proxy_pass http://127.0.0.1:8095;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```
`$proxy_add_x_forwarded_for` appends the visitor as the last hop, which is what the trust setting below expects; do not add `real_ip` modules. Forward the `Host` header unchanged: the API rejects state-changing requests whose `Origin` host differs from
the `Host` it receives (a proxy that rewrites `Host` breaks sign-in with a bad-origin error). Set
`COINCRAFT_PUBLIC_URL` to the same https origin.

Check end to end: `curl -fsS https://coincraft.example.com/api/health` from another machine, then sign in from a browser; a bad-origin error means `Host` is being rewritten.

### Home or LAN-only setups (no public domain)
You still need HTTPS. Two good ways; both keep the app published on `127.0.0.1:8095`. Either way the app is reachable only from the home network or the tailnet: a partner who is away from home must be on the tailnet (Tailscale), or on a VPN into your LAN for the Caddy option, to sign in.

**Tailscale.** Minimal steps: enable HTTPS certificates for your tailnet in the Tailscale admin console (see Tailscale's documentation), then on the server run `tailscale serve --bg 8095` (a bare port number proxies to the local service; `tailscale serve status` shows the result, `tailscale serve reset` undoes it) and open the `https://host.tailnet.ts.net` address it prints. Plain `http://<tailnet-ip>:8095` does not work for sign-in, because cookies are `Secure`. Everyone who uses CoinCraft this way, a partner included, must be on the tailnet, so away from home they need the Tailscale app switched on. Set `COINCRAFT_PUBLIC_URL=https://host.tailnet.ts.net`. Share the device with a partner through Tailscale if they have their own tailnet; an invite link is useless to someone outside it. Notes: the tailnet name becomes publicly visible in certificate transparency logs; and `serve` connects to the app from the host, so treat it like a proxy on the host for the client-IP step below (whether `serve` adds an `X-Forwarded-For` header is not documented here; if it does not, the app sees every visitor as the host itself, and for a household that only means everyone shares one sign-in throttle bucket: leaving the defaults is acceptable, and so is `COINCRAFT_TRUST_PROXY=0` in `.env`, which trusts no forwarded address, avoids the start-up warning and changes only that: the sign-in throttle is then shared by everybody). Do not use `tailscale funnel` for this service without blocking [`/mcp`](user-guide/agents-mcp.md#block-mcp-on-anything-public).

**Caddy with its internal CA (any LAN).**
1. Name: make `coincraft.example.lan` resolve to the host's LAN address for every device: an override in your router or Pi-hole style DNS, or a line in each device's hosts file (`192.0.2.10 coincraft.example.lan`).
2. Caddyfile on the host:
   ```caddyfile
   coincraft.example.lan {
       tls internal
       reverse_proxy 127.0.0.1:8095
   }
   ```
   Set `COINCRAFT_PUBLIC_URL=https://coincraft.example.lan`.
3. Trust Caddy's root certificate on each device. It is `pki/authorities/local/root.crt` inside Caddy's data directory (see Caddy's documentation for where your install keeps it). **Keep that data directory persistent** (a container needs a volume for `/data`): if it is lost, Caddy creates a new CA and every device must trust it again. How to install a CA differs per operating system and version; follow your OS documentation (system trust store on Linux, macOS and Windows; certificate profile on iOS; user CA on Android, which not every app honors). Install it on a phone before opening an invitation link from it.
4. Whether Web Push and PWA install work with a private CA depends on the browser and OS and is not tested here; Tailscale avoids the question.
5. Run Caddy as a host service, or as a container with its `/data` kept; allow ports 80 and 443 from the LAN in the host firewall. `.lan` is not a reserved name (`home.arpa` is; avoid `.local`, which clashes with mDNS).

The same Caddy site can also serve [`/mcp`](user-guide/agents-mcp.md) to an agent on the LAN; a public site on the same proxy must deny `/mcp`.

### Client IP and rate limiting
Login throttling is per client IP and per account (limits in [Operations](operations.md#password-reset-and-lockouts)). The app believes a forwarded client address only from
trusted peers; otherwise every visitor looks like the proxy and all share one throttle bucket (nobody is
locked out of their own data by that alone, but one attacker can lock everyone's logins). Two settings in `.env`:

- `COINCRAFT_TRUST_PROXY=1` (default) enables trust. `0` trusts nobody.
- `COINCRAFT_CADDY_CIDR`: the peer(s) the app sees your proxy as, for a proxy that appends the visitor as the
  last `X-Forwarded-For` hop (Caddy and the nginx sample do). Default: `COINCRAFT_CADDY_IP` + `/32`, meant for a
  proxy *container* attached to the `edge` network.

**Proxy on the host (the setup above).** The proxy connects to `127.0.0.1:8095`, which Docker forwards into
the container, so the app sees the **gateway address of the Docker network the port is published through**,
not the proxy's own address. In the default setup that is normally the `edge` network's gateway (the app's first non-internal network):
```sh
docker network inspect coincraft_edge --format '{{(index .IPAM.Config 0).Gateway}}'   # 172.30.60.1 by default
```
The network only exists once the stack has been created, so do this after step 5: start the stack, read the gateway, put it in `.env`, then recreate the app:
```sh
echo 'COINCRAFT_CADDY_CIDR=172.30.60.1/32' >> .env     # use the address printed above
docker compose up -d app
```
Check that it works: sign in from two different devices with a wrong password on one; only that device's
address should be throttled. (The app has no screen or log line that shows the client address it derived, a known gap; the startup log warns `TRUST_PROXY=1 but neither COINCRAFT_CADDY_CIDR nor COINCRAFT_TUNNEL_CIDR is set` when no proxy is trusted, see `docker compose logs app`.) If both are throttled together, also add the gateway of the tunnel network (`docker network inspect coincraft_tunnel ...`), comma-separated: which of the two networks Docker uses for the published port is not something to guess, and listing both is safe because both are your own host's gateways.
Trusting the gateway means any process on the host can forge the client IP; that is acceptable on a
single-purpose host and the reason not to trust a whole subnet.

**A CDN or second proxy in front of Caddy** (for example Cloudflare's orange cloud) is not covered: the app reads the **last** `X-Forwarded-For` hop that a trusted proxy appended, which would be the CDN's address, so all visitors behind one CDN node share a throttle bucket. Use a tunnel that the app understands (`COINCRAFT_TUNNEL_CIDR`, which reads `CF-Connecting-IP`) or accept the shared bucket.

**Proxy in a container.** Attach it to the `edge` network and pin its address (its name is `COINCRAFT_EDGE_NET`, default `coincraft_edge`, independent of `COINCRAFT_PROJECT`; leave `COINCRAFT_CADDY_CIDR` unset). In the proxy's own compose file:
```yaml
services:
  caddy:
    networks:
      coincraft_edge:
        ipv4_address: 172.30.60.250        # = COINCRAFT_CADDY_IP
networks:
  coincraft_edge:
    external: true
```
and in its Caddyfile proxy to the app by service name: `reverse_proxy app:8088` (the container port, not the published one).

**Tunnel.** A "tunnel" here means a service such as Cloudflare Tunnel that reaches the app from the internet and passes the visitor in `CF-Connecting-IP`. Run it as a container attached to the `tunnel` network (`COINCRAFT_TUNNEL_NET`, default `coincraft_tunnel`), pinned to `COINCRAFT_TUNNEL_IP`, with its ingress pointing at `http://app:8088`. The app then trusts `CF-Connecting-IP` from that address only, and refuses [`/mcp`](user-guide/agents-mcp.md) from it. A tunnel running as a host service looks like a host proxy to the app (same gateway address), so it cannot be told apart: use the container form. If you use no tunnel, ignore these settings.

The default subnets (`172.30.60.0/24`, `172.30.61.0/24`) are inside the private range `172.16.0.0/12`. If they clash with your VPN or other Docker networks
("Pool overlaps with other one"), or you run a second stack on the same host (the network names and subnets are fixed, not per project), change the names and `COINCRAFT_EDGE_SUBNET` / `COINCRAFT_TUNNEL_SUBNET` (and the IPs).
With `COINCRAFT_TRUST_PROXY=1` (the name in `.env`; compose passes it to the app as `TRUST_PROXY`) and no matching CIDR the app starts and logs a warning, which is expected until this step is done.

## 7. First sign-in
Open `https://coincraft.example.com`, sign in with the admin email and
password, and set up in this order: Settings (language, timezone, main currency), then your financial accounts (a new
instance has none; give each its *Initial balance* when you create it, which is how an opening balance is entered), then categories (a few built-in system categories exist; you create your own), then add your first entry. To add family members, open the admin
section in Settings and create an invite link for each (valid 7 days, single use; the link is built from `COINCRAFT_PUBLIC_URL`; the invitee picks their password and then sets their own language, timezone and currency in Settings; send it yourself; see [Administration](user-guide/admin.md)).
New accounts default to timezone `America/Costa_Rica` and main currency CRC.

Optional next steps, in this order:
1. **Exchange rates** (admins): a fresh install has **no rates**, so USD and EUR entries are flagged instead of converted. Either save a BCCR access token or switch the source to Manual in Settings, Administration, see [Administration](user-guide/admin.md).
2. **Financial month start**, if your month does not begin on the 1st: [Financial month start](user-guide/financial-month.md).
3. **Notifications** (each user): email, Telegram, push, and the optional per-transaction alert: [Notifications](user-guide/notifications.md).
4. **Bank-mail import** and, if you want it, the **AI assistant**: [Bank-mail import](user-guide/bank-mail.md), [AI assistant](user-guide/assistant.md).
5. **Agents**: [Agents (MCP)](user-guide/agents-mcp.md).
6. **Identity provider sign-in** (optional). [Enable OpenID Connect](#optional-openid-connect-sign-in).

## Optional OpenID Connect sign-in

OpenID Connect (OIDC) and first-sign-in account creation are both off by default.
The person managing the deployment enables them in the stack's `.env`. Control
provider access through application assignment at the identity provider. Keep a
local CoinCraft administrator password for provider outages.

### Register CoinCraft with your identity provider

1. Create a **confidential** web client. Enable the authorization code flow with S256 PKCE
   and allow the `openid` and `email` scopes.
2. Register the exact callback URL. For `https://coincraft.example.com`, it is
   `https://coincraft.example.com/api/auth/oidc/callback`.
3. Set access to the users or groups you want to admit. With account creation enabled,
   anyone assigned to the provider application and holding a provider-verified email can
   create a CoinCraft account on first sign-in.
4. Save the issuer, client ID and client secret. Include the `email` and `email_verified`
   claims in the ID token. Sign-in and linking require `email_verified: true`. For users who
   sign in only through OIDC, the provider must support fresh authentication
   (`prompt=login`, `max_age=0`) and return `auth_time`.

### Enable OIDC in CoinCraft

If you're updating an existing stack, apply migrations 0056 through 0058 as part of the
[normal upgrade](#upgrades). Set the following variables in the stack's `.env` file.
Use the issuer exactly as published by the provider, including any trailing slash.

```dotenv
COINCRAFT_OIDC_ENABLED=1
COINCRAFT_OIDC_ALLOW_PROVISIONING=0
COINCRAFT_OIDC_ISSUER=https://id.example.com/application/o/coincraft/
COINCRAFT_OIDC_ORIGIN=https://coincraft.example.com
COINCRAFT_OIDC_CLIENT_ID=coincraft
```

Set `COINCRAFT_OIDC_ALLOW_PROVISIONING=1` to allow the provider to create accounts.
With it off, invite new users to create a local account and link their provider
from Settings. Existing linked accounts can still sign in. CoinCraft records OIDC
account creation in the activity log.

Store the client secret in `./secrets/coincraft_oidc_client_secret` with the same
permissions as the [other app secrets](#3-secrets). Add the following entries to
`compose.override.yml` next to `compose.yml`.

```yaml
services:
  app:
    secrets:
      - coincraft_oidc_client_secret
secrets:
  coincraft_oidc_client_secret:
    file: ./secrets/coincraft_oidc_client_secret
```

If your provider uses a private CA, add a read-only mount under `services.app.volumes`
for the public CA bundle, such as `./oidc-ca.pem:/etc/coincraft/oidc-ca.pem:ro`.
Set `COINCRAFT_OIDC_CA_FILE=/etc/coincraft/oidc-ca.pem` in `.env`.

Run `docker compose up -d --wait app` from the stack directory. Open the configured HTTPS
origin and check that **Sign in with your identity provider** appears. Keep the callback's
query string out of reverse-proxy access logs because it carries an authorization code.
CoinCraft accepts up to 20 OIDC sign-in starts per client IP in a one-minute window.
Configure [client IP and rate limiting](#client-ip-and-rate-limiting) for your proxy
so users' requests are counted by their own address.
See [Sign in with an identity provider](user-guide/README.md#sign-in-with-an-identity-provider)
for the account flows users see.

### Authentik setup

Create an application with an **OAuth2/OpenID Provider**. Choose **Confidential**,
enable authorization code, add the callback with **Strict** matching, and turn on
**Include claims in ID token**. Keep the per-provider issuer and copy its value
from the discovery document. For an application slug of `coincraft`, discovery is
at `https://id.example.com/application/o/coincraft/.well-known/openid-configuration`.
In the application, use bindings to control which users or groups can sign in.
[Authentik OAuth2 provider setup](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/).

Authentik's default email scope reports email addresses as unverified. In Authentik
Admin, open **Customization → Property Mappings** and create a **Scope Mapping**
with scope name `email`. Enter this expression.

```python
email = request.user.email
verified_address = request.user.attributes.get("email_verified_address")
return {
    "email": email,
    "email_verified": bool(email and email == verified_address),
}
```

In the CoinCraft provider's scopes, select the custom email mapping in place of
Authentik's default email mapping. Keep the `openid` scope. Use Authentik's email
verification flow to populate the attribute automatically if you have a mail relay.
For manual verification, first confirm that the user controls the address. In
**Directory → Users**, edit that user and add the following to **Attributes**.
Keep existing attributes and use the exact address in the user's **Email** field.

```yaml
email_verified_address: "you@example.com"
```

Clear the verification attribute when the Authentik email changes. After saving the
attribute, start a fresh CoinCraft sign-in so Authentik issues a new ID token.
[Authentik email verification](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/).

### Verified email requirement

Sign-in and linking, including for accounts that are already linked, need the ID token to
carry the JSON boolean `"email_verified": true` together with `email`. Before upgrading,
sign in once through the provider and decode that ID token (or use the provider's
token-preview tool) to check. Some providers omit the claim or report `false` by default;
see [Authentik setup](#authentik-setup) for one example.

Without it, the user sees "Verify your email address with your identity provider before
continuing." and cannot sign in or link. Fix the claim at the provider, then start a fresh
sign-in from CoinCraft's login page. Users with a local password can sign in with it
meanwhile. For a user who has none, a deployment administrator sets one:

```sh
read -rsp 'New password: ' PW; echo      # bash
printf '%s\n' "$PW" | docker compose exec -T app coincraft-cli reset-password --email user@example.com
unset PW
```

This replaces the password, signs the user out everywhere, revokes their API tokens and
removes their provider link; two-factor stays. Give the user the password. After they
sign in with it, they link the provider again in **Settings → Security → Identity
provider**, which also needs the verified email.

### Disable access

Removing a provider assignment stops future provider sign-ins. To revoke both login
methods and existing CoinCraft access, disable the user in CoinCraft. Before turning
OIDC off, help provider-only users set a local password. Set `COINCRAFT_OIDC_ENABLED=0`
and recreate the app to turn off provider sign-in. A CoinCraft admin can issue a
password reset link to restore local access. A password change or reset removes the
existing provider link. Adding a first password to an OIDC-only account preserves it.
CoinCraft retains a hash of a linked identity when its account is deleted, so the still-assigned
provider identity cannot link or create a new account. A deployment administrator can
[clear the retained record](operations.md#allow-a-deleted-oidc-identity-to-link-again)
to let the identity link again.

## Upgrades
Take a [backup](operations.md#backups) first. Tag every build so you can roll back:
```sh
cd ~/src/coincraft && git fetch --tags && git checkout v<version>   # or, to follow the latest stable release: git checkout main && git pull
REV=$(git describe --tags --always)   # v0.2.0 on a tag, v0.2.0-4-g1a2b3c4 (4 commits after it) or a bare commit id
docker images coincraft            # your rollback target is the REV tag of the build you are replacing (step 1 created the first one)
docker build -f deploy/Dockerfile --build-arg COINCRAFT_COMMIT=$(git describe --always --dirty) -t coincraft:$REV -t coincraft:latest .
```
The stack directory holds a *copy* of `compose.yml` and `.env`, which drift from the repo: compare them and
carry over new variables (`diff deploy/compose.yml ~/coincraft-stack/compose.yml`, `diff <(cut -d= -f1 .env.example | sort -u) <(cut -d= -f1 ~/coincraft-stack/.env | sort -u)` to compare variable names only).
Then, in `~/coincraft-stack`:
```sh
docker compose run --rm migrate
docker compose up -d app
```
`up -d app` recreates the container because the `latest` tag now points at a new image. Downtime is the few seconds of the restart; the old app keeps running during `migrate`; migrations are not guaranteed to be compatible with the old binary, so when the release notes or `git diff` show a new migration, stop the app first (`docker compose stop app`). Read the [Changelog](changelog.md) first (its *Upgrading* notes say what to do per release; when you skip several releases, read every entry in between). To see exactly what a pull contains before building: `git log OLD..NEW --oneline` and `git diff --stat OLD..NEW -- backend/migrations deploy .env.example`. A new file under `backend/migrations` means a migration (`docker compose run --rm migrate`, always before `up -d app`); changes to `deploy/compose.yml` or `.env.example` mean carrying over variables.

**Or run `just deploy`.** From a clean `main` checkout, with `COINCRAFT_STACK` set to the stack directory (in the repo's gitignored `.env` or the shell), it does the steps above in one go: builds the image from the committed `HEAD`, takes a database dump into `<stack>/backups/<timestamp>/`, tags the image being replaced as `pre-<timestamp>`, stops the app, runs `migrate`, starts the app and waits for its healthcheck. If that fails before any migration ran, it puts the previous image back; if a migration ran, it leaves the app stopped and prints the dump path, because an older binary on a newer schema is unsafe and a [restore](operations.md#restore) is your decision. It refuses to run on another branch, with uncommitted changes, with a pinned `COINCRAFT_IMAGE` in the stack's `.env`, or while another deploy holds the lock. It does not back up attachments, sync your stack's `compose.yml` or `.env` with the repo, pull or tag anything, or touch the proxy. Variables: `COINCRAFT_STACK` (required), `COINCRAFT_IMAGE_REPO` (default `coincraft`), `COINCRAFT_DEPLOY_KEEP` (default 5: rollback images and dumps kept; older ones are pruned after a successful deploy, together with leftover `backups/.partial.*` directories from an interrupted deploy).

With `secrets/coincraft_backup_recipient` present, the database must already be running. The deploy
streams its dump to `db.dump.age` and stops before switching the app or running migrations if the
dump or encryption fails. Existing installs warn and write `db.dump` until you provision the public recipient
in [Encrypted database backups](#encrypted-database-backups). Older dumps keep their original
format. If you tested an earlier version with `secrets/coincraft_backup_identity` on the host,
move that identity to secure off-server storage for recovery of its older dumps before deploying.

**Which version am I running?** The version and commit are shown in `/api/health` and in Settings. The tag of your image says the same: `docker compose images app` prints it (`v2026.12.0`, or `v2026.12.0-4-g1a2b3c4` for a build after that release; a bare commit id comes from a clone without tags). Find the entry in the [Changelog](changelog.md) (`CHANGELOG.md` at the repository root) with that version; a commit id maps through `git describe --tags <id>` in your clone. Quote the image tag when you report an issue.

**Rollback.** Migrations are forward-only in practice (the `.down.sql` files can drop data and are not a supported
rollback path). To go back to the previous version you need the **pre-upgrade backup** and the previous image tag (step "Upgrades" above printed it; `docker images coincraft` lists it). Follow [Operations, Restore](operations.md#restore) with that image: it restores the dump into an empty database with the image that made it and leaves you running that image. **Everything entered after the backup is lost.** Then pin `COINCRAFT_IMAGE=coincraft:<previous-tag>` in `.env`; remove the pin (or set it to the new build's tag) before the next upgrade, because while it is set a newly built `latest` is ignored. Rolling back the image alone, without the database, only works if the upgrade ran no migration. The rollback sequence itself has not been rehearsed end to end; Operations says what was and was not tried.
