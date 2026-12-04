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
here=$(dirname "$(realpath "$0")")
env_file=$STACK/.env
tls=(coincraft_db_ca coincraft_db_tls_cert coincraft_db_tls_key)

project=$(sed -n 's/^COINCRAFT_PROJECT=//p' "$env_file" 2>/dev/null | tail -n1 || true)
project=${project:-coincraft}
if [ "$certs_only" = 0 ]; then
  # Never switch the image of existing data: any database volume of this project stops us.
  for v in pgdata pgdata18; do
    ! docker volume inspect "${project}_$v" >/dev/null 2>&1 \
      || { echo "Volume ${project}_$v exists: this script is for new installs only (see Operations for the optional 17 to 18 move). Nothing was changed." >&2; exit 1; }
  done
  ! grep -Eq '^[[:space:]]*(export[[:space:]]+)?COMPOSE_FILE=' "$env_file" 2>/dev/null \
    || { echo "$env_file already sets COMPOSE_FILE. Nothing was changed." >&2; exit 1; }
  for f in "${tls[@]}"; do
    [ ! -e "$STACK/secrets/$f" ] || { echo "secrets/$f exists. Nothing was changed." >&2; exit 1; }
  done
else
  grep -q '^COMPOSE_FILE=.*compose.secure.yml' "$env_file" 2>/dev/null \
    || { echo "$env_file does not select compose.secure.yml. Nothing was changed." >&2; exit 1; }
fi

work=$(mktemp -d -p "$([ -w /dev/shm ] && echo /dev/shm || echo "${TMPDIR:-/tmp}")")
trap 'rm -rf "$work"' EXIT
cd "$work"
ec=(-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes)
openssl req -x509 "${ec[@]}" -keyout ca.key -out ca.crt -days 3650 -subj '/CN=CoinCraft database CA' \
  -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign 2>/dev/null
openssl req -new "${ec[@]}" -keyout server.key -out server.csr -subj '/CN=db' 2>/dev/null
printf 'subjectAltName=DNS:db\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=serverAuth\n' > ext.cnf
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 3650 -extfile ext.cnf -out server.crt 2>/dev/null

install -m 0644 ca.crt "$STACK/secrets/coincraft_db_ca"
install -m 0644 server.crt "$STACK/secrets/coincraft_db_tls_cert"
install -m 0600 server.key "$STACK/secrets/coincraft_db_tls_key"
if [ "$certs_only" = 0 ]; then
  install -m 0644 "$here/compose.secure.yml" "$STACK/compose.secure.yml"
  { [ ! -s "$env_file" ] || [ -z "$(tail -c1 "$env_file")" ] || echo; echo 'COMPOSE_FILE=compose.yml:compose.secure.yml'; } >> "$env_file"
fi
echo "Database TLS ready in $STACK (the CA key was discarded). Next: docker compose up -d db --wait"
