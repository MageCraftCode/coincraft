#!/usr/bin/env bash
# Exercises deploy backup and restore with real age and a disposable PostgreSQL 17 container.
set -euo pipefail
umask 077

deploy=$(realpath "$(dirname "$0")/deploy.sh")
test_docker=$(command -v docker)
command -v age >/dev/null
command -v age-keygen >/dev/null
work=$(mktemp -d)
container=""
trap 'if [ -n "$container" ]; then "$test_docker" rm -fv "$container" >/dev/null; fi; rm -rf "$work"' EXIT
container=$("$test_docker" run -d --network none -e POSTGRES_USER=coincraft_owner \
  -e POSTGRES_DB=coincraft -e POSTGRES_HOST_AUTH_METHOD=trust postgres:17)
pg() { "$test_docker" exec -i "$container" "$@"; }
for ((attempt=0; attempt<60; attempt++)); do
  pg pg_isready -U coincraft_owner -h 127.0.0.1 -d coincraft >/dev/null && break
  sleep 1
done
pg psql -U coincraft_owner -d coincraft -v ON_ERROR_STOP=1 -c 'CREATE TABLE backup_test (value text);' \
  -c "INSERT INTO backup_test VALUES ('Fictional test record');" >/dev/null
pg createdb -U coincraft_owner restored

mkdir "$work/bin"
cat > "$work/bin/git" <<'EOF'
#!/usr/bin/env bash
case $1 in
  branch) echo main ;;
  status|archive) ;;
  describe) echo test-revision ;;
  rev-parse) echo abcdef1 ;;
  *) exit 1 ;;
esac
EOF
cat > "$work/bin/docker" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
if [[ $1 == compose ]]; then
  stack=$3
  shift 3
  printf '%s\n' "$*" >> "$stack/commands"
  if [[ ${4:-} == pg_dump ]]; then
    "$DOCKER_TEST_CLI" exec -i "$DOCKER_TEST_CONTAINER" "${@:4}"
    test ! -e "$stack/fail-dump"
  elif [[ ${4:-} == psql ]]; then
    echo 1
  fi
elif [[ $1 == build ]]; then
  cat >/dev/null
elif [[ $1 == image && $2 == inspect ]]; then
  echo sha256:123456789012
fi
EOF
chmod +x "$work/bin/"*
export DOCKER_TEST_CLI=$test_docker DOCKER_TEST_CONTAINER=$container

new_stack() {
  export COINCRAFT_STACK="$work/$1"
  mkdir -p "$COINCRAFT_STACK/secrets"
  touch "$COINCRAFT_STACK/compose.yml"
  identity="$COINCRAFT_STACK/secrets/coincraft_backup_identity"
}
run_deploy() { PATH="$work/bin:$PATH" bash "$deploy" > "$COINCRAFT_STACK/output" 2>&1; }
expect_failure() {
  if run_deploy; then
    echo "Deploy unexpectedly succeeded for $COINCRAFT_STACK" >&2
    exit 1
  fi
  if [[ -f $COINCRAFT_STACK/commands ]]; then
    ! grep -Eq '^(up|stop|run) ' "$COINCRAFT_STACK/commands" || exit 1
  fi
  if [[ -d $COINCRAFT_STACK/backups ]]; then
    test -z "$(find "$COINCRAFT_STACK/backups" -mindepth 1 -print)"
  fi
}

new_stack legacy
run_deploy
legacy=("$COINCRAFT_STACK"/backups/*/db.dump)
pg pg_restore --list < "${legacy[0]}" >/dev/null

new_stack encrypted
age-keygen -o "$identity" 2>/dev/null
run_deploy
encrypted=("$COINCRAFT_STACK"/backups/*/db.dump.age)
test -s "${encrypted[0]}"
test -z "$(find "$COINCRAFT_STACK/backups" -name db.dump -print)"
test "$(stat -c '%a' "$identity" "${encrypted[0]}")" = $'600\n600'
age-keygen -o "$work/unrelated-identity" 2>/dev/null
if age -d -i "$work/unrelated-identity" -- "${encrypted[0]}" > /dev/null 2>&1; then
  echo 'An unrelated identity unexpectedly decrypted the backup.' >&2
  exit 1
fi
age -d -i "$identity" -- "${encrypted[0]}" > "$work/restore.dump"
pg pg_restore -U coincraft_owner -d restored --clean --if-exists --exit-on-error < "$work/restore.dump"
test "$(pg psql -U coincraft_owner -d restored -Atc 'SELECT value FROM backup_test;')" = 'Fictional test record'

new_stack bad-key
printf '%s\n' 'invalid identity' > "$identity"
expect_failure

new_stack pg-dump-failure
age-keygen -o "$identity" 2>/dev/null
touch "$COINCRAFT_STACK/fail-dump"
expect_failure

new_stack encryption-failure
age-keygen -o "$identity" 2>/dev/null
printf '#!/usr/bin/env bash\ncat >/dev/null\nprintf partial\nexit 1\n' > "$work/bin/age"
chmod +x "$work/bin/age"
expect_failure

echo 'Deploy backup and PostgreSQL restore checks passed.'
