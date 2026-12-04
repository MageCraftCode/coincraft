#!/usr/bin/env bash
# Disposable-container tests for TLS to PostgreSQL (ADR 0006, part B). Run from the repo root: `just test-db-tls`.
# Needs docker + compose, openssl, jq, and unshare (user namespaces: it maps the host name `db` for the
# sqlx client without touching the system's /etc/hosts). Containers, volumes and networks are named
# `dbtls-*`, ports are 45100-45999, and everything is removed on exit. The app image is `dbtls-app:test`
# (built here from the working tree when missing); `coincraft:latest` is never used.
set -euo pipefail
umask 077

repo=$(git rev-parse --show-toplevel)
IMAGE=${DBTLS_IMAGE:-dbtls-app:test}
work=$(mktemp -d)
passed=0
pass() { passed=$((passed + 1)); echo "ok   $*"; }
fail() { echo "FAIL $*" >&2; exit 1; }

cleanup() {
  docker ps -aq --filter 'name=^dbtls-' | xargs -r docker rm -fv >/dev/null 2>&1 || true
  docker volume ls -q --filter 'name=^dbtls-' | xargs -r docker volume rm >/dev/null 2>&1 || true
  docker network ls -q --filter 'name=^dbtls-' | xargs -r docker network rm >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

docker image inspect "$IMAGE" >/dev/null 2>&1 \
  || docker build -q -f "$repo/deploy/Dockerfile" --build-arg COINCRAFT_COMMIT=dbtls -t "$IMAGE" "$repo" >/dev/null

# --- the sqlx client (production TLS stack) ---------------------------------------------------------------
cd "$repo/backend"
bin=$(SQLX_OFFLINE=true cargo test -p coincraft --test db_tls --no-run 2>&1 | sed -n 's/.*(\(target\/debug\/deps\/db_tls-[0-9a-f]*\))$/\1/p')
bin=$PWD/$bin; [ -x "$bin" ] || fail "db_tls test binary not found"
cd "$repo"
printf '127.0.0.1 localhost db dbx\n' > "$work/hosts"; echo 'hosts: files' > "$work/nss"
# client NAME EXPECT URL [ENV=VAL...]: run the sqlx test against URL; `db`/`dbx` resolve to 127.0.0.1.
client() {
  local name=$1 expect=$2 url=$3; shift 3
  unshare -rm sh -c 'mount --bind "$1" /etc/hosts && mount --bind "$2" /etc/nsswitch.conf && shift 2 && exec env "$@"' _ \
    "$work/hosts" "$work/nss" DBTLS_URL="$url" DBTLS_EXPECT="$expect" "$@" "$bin" --ignored --exact connection_matches_expectation >"$work/out" 2>&1 \
    && pass "$name" || { cat "$work/out" >&2; fail "$name"; }
}
group() { # group NAME PORT OPENSSL-GROUPS EXPECTED-GROUP
  local got
  # OpenSSL prints "Negotiated TLS1.3 group" for the hybrid group and "Peer Temp Key" for classic ones.
  got=$(openssl s_client -starttls postgres -connect "127.0.0.1:$2" -groups "$3" -servername db </dev/null 2>&1 \
    | sed -n 's/^Negotiated TLS1.3 group: //p; s/^Peer Temp Key: \(ECDH, \)\?\([^,]*\),.*/\2/p')
  [ "$got" = "$4" ] && pass "$1 (negotiated $got)" || fail "$1: negotiated '${got}', wanted $4"
}
wait_pg() { for _ in $(seq 60); do docker exec "$1" pg_isready -q -h 127.0.0.1 -U coincraft_owner && return; sleep 1; done; fail "$1 not ready"; }

# --- certificates from the real setup script ---------------------------------------------------------------
new_stack() { # new_stack PROJECT: a stack dir with compose.yml, secrets/ and a unique .env
  local p=$1 d=$work/$1; mkdir -p "$d/secrets"; cp deploy/compose.yml "$d/"
  printf 'COINCRAFT_PROJECT=%s\nCOINCRAFT_IMAGE=%s\nCOINCRAFT_PUBLISH=127.0.0.1:%s\nCOINCRAFT_EDGE_NET=%s-edge\nCOINCRAFT_TUNNEL_NET=%s-tunnel\nCOINCRAFT_EDGE_SUBNET=10.245.%s.0/24\nCOINCRAFT_TUNNEL_SUBNET=10.245.%s.0/24\n' \
    "$p" "$IMAGE" "$2" "$p" "$p" "$3" "$4" > "$d/.env"
  printf '1:%s\n' "$(openssl rand -base64 32)" > "$d/secrets/coincraft_kek"
  openssl rand -base64 48 > "$d/secrets/coincraft_pepper"
  openssl rand -hex 24 > "$d/secrets/coincraft_db_owner_password"
  openssl rand -hex 24 > "$d/secrets/coincraft_db_app_password"
  chmod 644 "$d"/secrets/*
}
new_stack dbtls-sec 45900 201 202
S=$work/dbtls-sec
docker volume create dbtls-sec_pgdata >/dev/null
deploy/setup-db-tls.sh "$S" >/dev/null 2>&1 && fail "setup ran although a database volume exists"
[ ! -e "$S/secrets/coincraft_db_ca" ] && ! grep -q COMPOSE_FILE "$S/.env" || fail "refused setup still changed the stack"
docker volume rm dbtls-sec_pgdata >/dev/null
pass "setup refuses when a database volume exists, changing nothing"
deploy/setup-db-tls.sh "$S" >/dev/null
grep -qx 'COMPOSE_FILE=compose.yml:compose.secure.yml' "$S/.env" && pass "setup selects the overlay in .env" || fail "COMPOSE_FILE missing"
[ "$(stat -c %a "$S/secrets/coincraft_db_tls_key")" = 600 ] && [ "$(stat -c %a "$S/secrets/coincraft_db_tls_cert")" = 644 ] || fail "certificate file modes"
[ "$(grep -rl 'PRIVATE KEY' "$S" | wc -l)" = 1 ] && [ "$(grep -rl 'PRIVATE KEY' "$S")" = "$S/secrets/coincraft_db_tls_key" ] || fail "a key other than the server key is left in the stack"
openssl verify -CAfile "$S/secrets/coincraft_db_ca" "$S/secrets/coincraft_db_tls_cert" >/dev/null || fail "server cert does not verify against the CA"
openssl x509 -in "$S/secrets/coincraft_db_tls_cert" -noout -ext subjectAltName | grep -q 'DNS:db$' || fail "SAN db"
pass "certificates: SAN db, signed by the CA, server key 0600, no CA key left in the stack"
deploy/setup-db-tls.sh "$S" >/dev/null 2>&1 && fail "setup ran twice" || pass "setup refuses a second run"

# --- the setup guard never fails open ---------------------------------------------------------------------
setup="$repo/deploy/setup-db-tls.sh"
guard_stack() { # guard_stack NAME ENV-LINES: a bare stack dir
  mkdir -p "$work/$1/secrets"; cp deploy/compose.yml "$work/$1/"; printf '%s\n' "$2" > "$work/$1/.env"
}
refused() { # refused NAME STACKNAME [ENV=VAL...]: setup must exit non-zero and change nothing
  local n=$1 d=$work/$2; shift 2
  if env "$@" "$setup" "$d" >/dev/null 2>&1; then fail "guard: $n was not refused"; fi
  [ -z "$(ls -A "$d/secrets")" ] && ! grep -q COMPOSE_FILE "$d/.env" && pass "guard: $n refused, nothing changed" || fail "guard: $n changed the stack"
}
guard_stack g1 'COMPOSE_PROJECT_NAME=dbtls-g1'; docker volume create dbtls-g1_pgdata >/dev/null
refused "COMPOSE_PROJECT_NAME in .env" g1
guard_stack g2 ''; docker volume create dbtls-g2_pgdata >/dev/null
refused "COMPOSE_PROJECT_NAME in the shell" g2 COMPOSE_PROJECT_NAME=dbtls-g2
guard_stack g3 'COINCRAFT_PROJECT="dbtls-g3"'; docker volume create dbtls-g3_pgdata >/dev/null
refused "quoted COINCRAFT_PROJECT" g3
guard_stack g4 'COINCRAFT_PROJECT=dbtls-g4'; docker volume create --label com.docker.compose.project=dbtls-g4 --label com.docker.compose.volume=pgdata18 dbtls-g4-x >/dev/null
refused "a volume labelled pgdata18 with an unrelated name" g4
guard_stack g6 'COINCRAFT_PROJECT=dbtls-g6'; docker volume create --label com.docker.compose.project=dbtls-g6 --label com.docker.compose.volume=pgdata dbtls-g6-data >/dev/null
refused "a volume labelled pgdata whose name lacks pgdata" g6
guard_stack g5 'COINCRAFT_PROJECT=dbtls-g5'
refused "docker unavailable" g5 DOCKER_HOST=unix:///nonexistent/dbtls.sock
(cd "$work" && "$setup" g5 >/dev/null 2>&1) && [ -s "$work/g5/secrets/coincraft_db_ca" ] && pass "relative STACK_DIR works on a clean project" || fail "relative STACK_DIR"
docker volume rm dbtls-g1_pgdata dbtls-g2_pgdata dbtls-g3_pgdata dbtls-g4-x dbtls-g6-data >/dev/null

# --- standalone servers (same flags as the overlay) -----------------------------------------------------
pg() { # pg NAME IMAGE PORT [postgres args...]: trust-auth server with the stack's certs copied as the overlay does
  local n=$1 i=$2 p=$3; shift 3
  docker run -d --name "$n" -p "127.0.0.1:$p:5432" -e POSTGRES_USER=coincraft_owner -e POSTGRES_DB=coincraft \
    -e POSTGRES_HOST_AUTH_METHOD=trust -v "$S/secrets:/s:ro" --tmpfs /run/pgtls:mode=0755 --entrypoint sh "$i" -ec '
      install -m 0644 -o postgres -g postgres /s/coincraft_db_tls_cert /run/pgtls/server.crt
      install -m 0600 -o postgres -g postgres /s/coincraft_db_tls_key /run/pgtls/server.key
      exec docker-entrypoint.sh "$@"' -- postgres "$@" >/dev/null
  wait_pg "$n"
}
CA=$S/secrets/coincraft_db_ca
tlsargs=(-c ssl=on -c ssl_cert_file=/run/pgtls/server.crt -c ssl_key_file=/run/pgtls/server.key)
u() { echo "postgres://coincraft_owner@db:$1/coincraft$2"; }

docker run -d --name dbtls-pg17-plain -p 127.0.0.1:45101:5432 -e POSTGRES_USER=coincraft_owner -e POSTGRES_DB=coincraft \
  -e POSTGRES_HOST_AUTH_METHOD=trust postgres:17 >/dev/null; wait_pg dbtls-pg17-plain
client "PG17 without TLS works with default settings" plain "$(u 45101 '')"
client "verify-full against a server without TLS fails clearly" 'error:server does not support TLS' "$(u 45101 "?sslmode=verify-full&sslrootcert=$CA")"
client "PGSSLMODE=verify-full in the environment changes the default" 'error:server does not support TLS' "$(u 45101 '')" PGSSLMODE=verify-full

pg dbtls-pg17-tls postgres:17 45102 "${tlsargs[@]}"
client "PG17 with classical TLS: prefer encrypts" tls "$(u 45102 '')"
client "PG17 with classical TLS: verify-full with the CA" tls "$(u 45102 "?sslmode=verify-full&sslrootcert=$CA")"

pg dbtls-pg18-hybrid-only postgres:18 45103 "${tlsargs[@]}" -c ssl_min_protocol_version=TLSv1.3 -c ssl_groups=X25519MLKEM768
group "PG18 hybrid-only server: openssl negotiates X25519MLKEM768" 45103 X25519MLKEM768 X25519MLKEM768
client "the app's sqlx client connects to a hybrid-only server (so it offers X25519MLKEM768)" tls "$(u 45103 "?sslmode=verify-full&sslrootcert=$CA")"

pg dbtls-pg18-badhs postgres:18 45104 "${tlsargs[@]}" -c ssl_min_protocol_version=TLSv1.2 -c ssl_max_protocol_version=TLSv1.2 -c ssl_ciphers=AES128-SHA
client "SSL on + failing handshake: prefer does NOT fall back to plaintext" 'error:' "$(u 45104 '?sslmode=prefer')"
docker exec dbtls-pg18-badhs psql -U coincraft_owner -d coincraft -Atc "select count(*) from pg_stat_activity where usename='coincraft_owner' and client_addr is not null and application_name <> 'psql'" | grep -qx 0 \
  && pass "no plaintext session was opened by the failed prefer" || fail "a session exists after failed prefer"

# --- the real overlay, end to end ---------------------------------------------------------------------------
cat > "$S/ports.yml" <<'YML'
services:
  db:
    ports: ["127.0.0.1:45901:5432"]
    networks: [internal, pub]
networks:
  pub: {}
YML
export COMPOSE_FILE=compose.yml:compose.secure.yml:ports.yml
dc() { (cd "$S" && docker compose "$@"); }
cfg=$(dc --profile tools config --format json)
jq -e '.services.db.image=="postgres:18" and (.services.db.volumes|map(.target)==["/var/lib/postgresql"]) and (.services.app.environment.DATABASE_URL|test("sslmode=verify-full&sslrootcert=/run/secrets/coincraft_db_ca")) and (.services.migrate.environment.DATABASE_URL|test("verify-full"))' <<<"$cfg" >/dev/null \
  && pass "overlay config: postgres:18, data at /var/lib/postgresql, verify-full with the CA" || fail "overlay config"
dc up -d db --wait >/dev/null 2>&1
dc exec -T db test -f /var/lib/postgresql/18/docker/PG_VERSION && pass "PG18 data lives under /var/lib/postgresql (PGDATA 18/docker)" || fail "PGDATA"
group "overlay PG18 negotiates X25519MLKEM768 by default" 45901 X25519MLKEM768:X25519 X25519MLKEM768
group "overlay PG18 falls back to X25519 for a classic client" 45901 X25519 X25519
group "overlay PG18 falls back to prime256v1 for a classic client" 45901 prime256v1 prime256v1
pw=$(cat "$S/secrets/coincraft_db_owner_password")
o() { echo "postgres://coincraft_owner:$pw@db:45901/coincraft$1"; }
client "overlay: sqlx verify-full with the generated CA (custom root + webpki roots)" tls "$(o "?sslmode=verify-full&sslrootcert=$CA")"
client "overlay: sslmode=require encrypts without verifying" tls "$(o '?sslmode=require')"
client "overlay: sslmode=disable is rejected by the server (hostssl only)" 'error:pg_hba.conf rejects connection' "$(o '?sslmode=disable')"
client "overlay: verify-full without the CA is rejected" 'error:' "$(o '?sslmode=verify-full')"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout "$work/other.key" -out "$work/other.crt" -subj /CN=other -days 2 2>/dev/null
client "overlay: verify-full with a different CA is rejected" 'error:' "$(o "?sslmode=verify-full&sslrootcert=$work/other.crt")"
client "overlay: verify-full rejects a name not in the SAN" 'error:' "$(echo "$(o "?sslmode=verify-full&sslrootcert=$CA")" | sed 's/@db:/@dbx:/')"
client "overlay: verify-ca accepts a name not in the SAN" tls "$(echo "$(o "?sslmode=verify-ca&sslrootcert=$CA")" | sed 's/@db:/@dbx:/')"
docker inspect -f '{{.Config.Image}}' "$(dc ps -q db)" | grep -qx postgres:18 || fail "db image"

mig_out=$(dc run --rm -e 'DATABASE_URL=postgres://db/coincraft?sslmode=verify-full' migrate 2>&1 || true)
[[ $mig_out == *UnknownIssuer* && $mig_out != *"$(cat "$S/secrets/coincraft_db_owner_password")"* && $mig_out != *"$(cat "$S/secrets/coincraft_db_app_password")"* && $mig_out != *postgres://* ]] \
  && pass "migrate reports the TLS cause (UnknownIssuer), not just 'cannot connect'" || fail "migrate hides the TLS error"
dc run --rm migrate >/dev/null 2>&1 && pass "migrate runs over verify-full" || fail "migrate over TLS"
dc up -d app --wait >/dev/null 2>&1 && pass "app healthy over verify-full" || { dc logs app >&2; fail "app unhealthy"; }
[ "$(curl -fsS http://127.0.0.1:45900/api/health | jq -r '.db')" = ok ] || fail "health db"
app_ssl=$(dc exec -T db psql -U coincraft_owner -d coincraft -Atc "select s.ssl, s.version from pg_stat_ssl s join pg_stat_activity a using (pid) where a.usename='coincraft_app' limit 1")
[ "$app_ssl" = 't|TLSv1.3' ] && pass "fresh install end to end: the app's own connection is TLSv1.3" || fail "app connection is not TLS ('$app_ssl')"
deploy/setup-db-tls.sh "$S" >/dev/null 2>&1 && fail "setup ran on a stack with a volume" || pass "setup refuses once the database volume exists"

cp "$CA" "$work/old-ca"
deploy/setup-db-tls.sh --certs-only "$S" >/dev/null
dc restart db >/dev/null 2>&1; dc up -d db --wait >/dev/null 2>&1
client "--certs-only: new CA verifies after a db restart" tls "$(o "?sslmode=verify-full&sslrootcert=$CA")"
client "--certs-only: the old CA no longer verifies" 'error:' "$(o "?sslmode=verify-full&sslrootcert=$work/old-ca")"
dc down -v >/dev/null 2>&1
unset COMPOSE_FILE

# --- an existing install is unchanged -----------------------------------------------------------------------
new_stack dbtls-old 45910 203 204
O=$work/dbtls-old
ocfg=$(cd "$O" && docker compose --profile tools config --format json)
jq -e '.services.db.image=="postgres:17" and (.services.db.volumes|map(.target)==["/var/lib/postgresql/data"]) and .services.app.environment.DATABASE_URL=="postgres://db/coincraft" and .services.migrate.environment.DATABASE_URL=="postgres://db/coincraft"' <<<"$ocfg" >/dev/null \
  && pass "upgrade: compose.yml alone is still PostgreSQL 17, data/ volume, plain DATABASE_URL" || fail "legacy config changed"
(cd "$O" && docker compose up -d db --wait >/dev/null 2>&1 && docker compose run --rm migrate >/dev/null 2>&1 && docker compose up -d app --wait >/dev/null 2>&1) \
  && pass "upgrade: existing-style stack still starts, migrates and is healthy" || fail "legacy stack"
(cd "$O" && docker compose exec -T db psql -U coincraft_owner -d coincraft -Atc "select s.ssl from pg_stat_ssl s join pg_stat_activity a using (pid) where a.usename='coincraft_app' limit 1") | grep -qx f \
  && pass "upgrade: the app connection is plaintext as before" || fail "legacy app connection"

( cd backend && cargo tree -i ring 2>&1 | grep -q 'did not match any packages\|nothing to print' ) && pass "cargo tree -i ring is empty" || fail "ring is in the dependency tree"
echo "all $passed checks passed"
