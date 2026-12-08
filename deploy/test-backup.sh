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
pg createdb -U coincraft_owner legacy_restored

mkdir "$work/bin"
identity="$work/off-host-backup-identity"
age-keygen -pq -o "$identity" 2>/dev/null
age-keygen -y "$identity" > "$work/public-recipient"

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
touch "$COINCRAFT_STACK/docker-called"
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
  recipient="$COINCRAFT_STACK/secrets/coincraft_backup_recipient"
}
# A private identity string anywhere in the stack directory means a key is stored on the server.
has_private_key() { grep -rqa 'AGE-SECRET-KEY' "$COINCRAFT_STACK"; }
# grep exits 1 for "not found" and 2 for a read error: only 1 may pass.
assert_no_private_key() {
  local rc=0
  has_private_key || rc=$?
  if [ "$rc" -ne 1 ]; then
    echo "A private age key was found in (or could not be searched in) $COINCRAFT_STACK, grep status $rc" >&2
    exit 1
  fi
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
assert_no_private_key
run_deploy
assert_no_private_key
grep -q 'writing a plaintext database dump' "$COINCRAFT_STACK/output"
legacy=("$COINCRAFT_STACK"/backups/*/db.dump)
pg pg_restore --list < "${legacy[0]}" >/dev/null
pg pg_restore -U coincraft_owner -d legacy_restored --exit-on-error < "${legacy[0]}"
test "$(pg psql -U coincraft_owner -d legacy_restored -Atc 'SELECT value FROM backup_test;')" = 'Fictional test record'

new_stack encrypted
cp "$work/public-recipient" "$recipient"
assert_no_private_key
run_deploy
assert_no_private_key
encrypted=("$COINCRAFT_STACK"/backups/*/db.dump.age)
test -s "${encrypted[0]}"
test -z "$(find "$COINCRAFT_STACK/backups" -name db.dump -print)"
test ! -e "$COINCRAFT_STACK/secrets/coincraft_backup_identity"
test "$(stat -c '%a' "$identity" "${encrypted[0]}")" = $'600\n600'
age-keygen -pq -o "$work/unrelated-identity" 2>/dev/null
if age -d -i "$work/unrelated-identity" -- "${encrypted[0]}" > /dev/null 2>&1; then
  echo 'An unrelated identity unexpectedly decrypted the backup.' >&2
  exit 1
fi
age -d -i "$identity" -- "${encrypted[0]}" > "$work/restore.dump"
pg pg_restore -U coincraft_owner -d restored --clean --if-exists --exit-on-error < "$work/restore.dump"
test "$(pg psql -U coincraft_owner -d restored -Atc 'SELECT value FROM backup_test;')" = 'Fictional test record'

new_stack stale-partial
mkdir -p "$work/outside" "$COINCRAFT_STACK/backups/1-1" "$COINCRAFT_STACK/backups/.partial.stale"
touch "$work/outside/keep" "$COINCRAFT_STACK/backups/.partial.stale/db.dump" "$COINCRAFT_STACK/backups/.partial.file"
ln -s "$work/outside" "$COINCRAFT_STACK/backups/.partial.link"
run_deploy
test ! -e "$COINCRAFT_STACK/backups/.partial.stale"
test -d "$COINCRAFT_STACK/backups/1-1"
test -f "$work/outside/keep"
test -f "$COINCRAFT_STACK/backups/.partial.file"
test -L "$COINCRAFT_STACK/backups/.partial.link"
test "$(find "$COINCRAFT_STACK/backups" -name db.dump -type f | wc -l)" = 1

new_stack private-key-on-server
cp "$identity" "$COINCRAFT_STACK/secrets/coincraft_backup_identity"
has_private_key # the check must be able to fail: this deliberate case is detected
expect_failure
grep -q 'Move it off the server' "$COINCRAFT_STACK/output"
test ! -e "$COINCRAFT_STACK/docker-called"

new_stack classic-recipient
age-keygen -pq=false -o "$work/classic-identity" 2>/dev/null
age-keygen -y "$work/classic-identity" > "$recipient" 2>/dev/null
expect_failure
grep -q 'Expected one post-quantum age recipient' "$COINCRAFT_STACK/output"
test ! -e "$COINCRAFT_STACK/docker-called"

new_stack multiple-recipients
cat "$work/public-recipient" "$work/public-recipient" > "$recipient"
expect_failure
grep -q 'Expected one post-quantum age recipient' "$COINCRAFT_STACK/output"
test ! -e "$COINCRAFT_STACK/docker-called"

new_stack old-age
cp "$work/public-recipient" "$recipient"
printf '#!/usr/bin/env bash\nif [ "$1" = --version ]; then echo v1.2.1; else exit 99; fi\n' > "$work/bin/age"
chmod +x "$work/bin/age"
expect_failure
grep -q 'age 1.3.0 or newer is required' "$COINCRAFT_STACK/output"
test ! -e "$COINCRAFT_STACK/docker-called"
rm "$work/bin/age"

new_stack pg-dump-failure
cp "$work/public-recipient" "$recipient"
touch "$COINCRAFT_STACK/fail-dump"
expect_failure

new_stack encryption-failure
cp "$work/public-recipient" "$recipient"
printf '#!/usr/bin/env bash\nif [ "$1" = --version ]; then echo v1.3.0; exit 0; fi\ncat >/dev/null\nprintf partial\nexit 1\n' > "$work/bin/age"
chmod +x "$work/bin/age"
expect_failure
grep -q 'Encrypted database dump failed' "$COINCRAFT_STACK/output"

echo 'Deploy backup and PostgreSQL restore checks passed.'
