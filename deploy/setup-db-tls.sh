#!/usr/bin/env bash
# New installs only: generate the database CA and server certificate (SAN db) and select the secure overlay.
# Usage: deploy/setup-db-tls.sh STACK_DIR                 first setup (stack has compose.yml and secrets/, no database yet)
#        deploy/setup-db-tls.sh --certs-only STACK_DIR    replace the certificates of a stack already on the overlay
# The CA key lives in a temp dir for the length of this script and is deleted; it is never kept on the host.
set -euo pipefail
umask 077

certs_only=0
if [ "${1:-}" = --certs-only ]; then certs_only=1; shift; fi
STACK=${1:-}
[ -n "$STACK" ] && [ -f "$STACK/compose.yml" ] && [ -d "$STACK/secrets" ] \
  || { echo "usage: $0 [--certs-only] STACK_DIR (a stack dir with compose.yml and secrets/). Nothing was changed." >&2; exit 1; }
STACK=$(realpath "$STACK")
here=$(dirname "$(realpath "$0")")
env_file=$STACK/.env
tls=(coincraft_db_ca coincraft_db_tls_cert coincraft_db_tls_key)
die() { echo "$* Nothing was changed." >&2; exit 1; }

if [ "$certs_only" = 0 ]; then
  command -v jq >/dev/null || die "jq is required."
  # Ask compose for the project name (it applies .env, quotes, COMPOSE_PROJECT_NAME and COINCRAFT_PROJECT in
  # its own order). Any failure here, or of docker below, aborts: the guard must never fail open.
  project=$(docker compose --project-directory "$STACK" -f "$STACK/compose.yml" config --format json | jq -er .name) \
    || die "Cannot resolve the compose project name."
  # Never switch the image of existing data: any pgdata volume of this project (by label or by name) stops us.
  # A `-p NAME` you use on the command line must be set as COMPOSE_PROJECT_NAME for this check to see it.
  by_label=$(docker volume ls -q --filter "label=com.docker.compose.project=$project" --filter label=com.docker.compose.volume=pgdata) || die "docker volume ls failed."
  by_label18=$(docker volume ls -q --filter "label=com.docker.compose.project=$project" --filter label=com.docker.compose.volume=pgdata18) || die "docker volume ls failed."
  by_name=$(docker volume ls -q --filter "name=^${project}_pgdata") || die "docker volume ls failed."
  found=$(printf '%s\n%s\n%s\n' "$by_label" "$by_label18" "$by_name" | grep . | sort -u || true)
  [ -z "$found" ] || die "Database volume(s) of project $project exist (${found//$'\n'/ }): this script is for new installs only (see Operations for the optional 17 to 18 move)."
  ! grep -Eq '^[[:space:]]*(export[[:space:]]+)?COMPOSE_FILE=' "$env_file" 2>/dev/null \
    || die "$env_file already sets COMPOSE_FILE."
  for f in "${tls[@]}"; do
    [ ! -e "$STACK/secrets/$f" ] || die "secrets/$f exists."
  done
else
  grep -q '^COMPOSE_FILE=.*compose.secure.yml' "$env_file" 2>/dev/null \
    || die "$env_file does not select compose.secure.yml."
fi

# The CA key must never reach persistent storage: RAM-backed directories only.
base=
for d in /dev/shm "${XDG_RUNTIME_DIR:-}"; do [ -n "$d" ] && [ -d "$d" ] && [ -w "$d" ] && { base=$d; break; }; done
[ -n "$base" ] || die "No RAM-backed temp directory (/dev/shm or XDG_RUNTIME_DIR) for the CA key."
work=$(mktemp -d -p "$base")
trap 'rm -rf "$work"' EXIT
cd "$work"
ec=(-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes)
openssl req -x509 "${ec[@]}" -keyout ca.key -out ca.crt -days 3650 -subj '/CN=CoinCraft database CA' \
  -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign 2>/dev/null
openssl req -new "${ec[@]}" -keyout server.key -out server.csr -subj '/CN=db' 2>/dev/null
printf 'subjectAltName=DNS:db\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=serverAuth\n' > ext.cnf
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 3650 -extfile ext.cnf -out server.crt 2>/dev/null

# Write all three next to their final names first, then rename: the old set stays until the new one is complete.
sec=$STACK/secrets
install -m 0644 ca.crt "$sec/.coincraft_db_ca.new"
install -m 0644 server.crt "$sec/.coincraft_db_tls_cert.new"
install -m 0600 server.key "$sec/.coincraft_db_tls_key.new"
for f in "${tls[@]}"; do mv -f "$sec/.$f.new" "$sec/$f"; done
if [ "$certs_only" = 0 ]; then
  install -m 0644 "$here/compose.secure.yml" "$STACK/compose.secure.yml"
  { [ ! -s "$env_file" ] || [ -z "$(tail -c1 "$env_file")" ] || echo; echo 'COMPOSE_FILE=compose.yml:compose.secure.yml'; } >> "$env_file"
fi
echo "Database TLS ready in $STACK (the CA key was discarded). Next: docker compose up -d db --wait"
