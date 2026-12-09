#!/usr/bin/env bash
# One-command upgrade of a running stack: build HEAD of main, dump the DB, migrate, switch, roll back on failure.
# Docs: docs/book/src/install.md ("Upgrades"). Run from the repo root (`just deploy`).
set -euo pipefail

# `just` loads the repo's dev .env into our environment and compose prefers the environment over the stack's
# .env, so restart with only the variables this script needs.
if [ -z "${COINCRAFT_DEPLOY_CLEAN:-}" ]; then
  keep=(PATH HOME USER LANG COINCRAFT_STACK COINCRAFT_IMAGE_REPO COINCRAFT_DEPLOY_KEEP)
  while IFS= read -r v; do keep+=("$v"); done < <(compgen -e | grep '^DOCKER_' || true)
  args=()
  for v in "${keep[@]}"; do [ -z "${!v+x}" ] || args+=("$v=${!v}"); done
  exec env -i "${args[@]}" COINCRAFT_DEPLOY_CLEAN=1 bash "$0" "$@"
fi
umask 077

REPO=${COINCRAFT_IMAGE_REPO:-coincraft}
KEEP=${COINCRAFT_DEPLOY_KEEP:-5}
STACK=${COINCRAFT_STACK:-}
[ -n "$STACK" ] || { echo "COINCRAFT_STACK is not set (the stack directory with compose.yml and secrets/). Nothing was changed." >&2; exit 1; }
[ -f "$STACK/compose.yml" ] || { echo "$STACK/compose.yml not found. Nothing was changed." >&2; exit 1; }
case $KEEP in '' | *[!0-9]*) echo "COINCRAFT_DEPLOY_KEEP must be a number. Nothing was changed." >&2; exit 1 ;; esac

# 1. Preconditions: nothing is touched before they all pass.
[ "$(git branch --show-current)" = main ] || { echo "Not on branch main. Nothing was changed." >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "Working tree is not clean (commit or stash first). Nothing was changed." >&2; exit 1; }
if grep -Eq '^[[:space:]]*(export[[:space:]]+)?COINCRAFT_IMAGE=' "$STACK/.env" 2>/dev/null; then
  echo "$STACK/.env pins COINCRAFT_IMAGE, so a new $REPO:latest would be ignored. Remove the pin. Nothing was changed." >&2
  exit 1
fi

# 2. Lock, held until the script exits.
exec 9>"$STACK/.deploy.lock"
flock -n 9 || { echo "another deploy is running" >&2; exit 2; }

export COINCRAFT_IMAGE="$REPO:latest"
dc() { docker compose --project-directory "$STACK" "$@"; }
# Empty output when the version cannot be read (db down, no table yet).
migration_version() { dc exec -T db psql -U coincraft_owner -d coincraft -Atc 'select max(version) from _sqlx_migrations' 2>/dev/null || true; }
image_id() { docker image inspect --format '{{.Id}}' "$1" 2>/dev/null || true; }
short() { local s=${1#sha256:}; echo "${s:0:12}"; }

backup_recipient_file="$STACK/secrets/coincraft_backup_recipient"
legacy_identity="$STACK/secrets/coincraft_backup_identity"
backup_recipient=""
dump_name=db.dump
if [ -d "$STACK/secrets" ] && [ ! -x "$STACK/secrets" ]; then
  echo "Cannot check for a backup recipient in $STACK/secrets. Nothing was switched." >&2
  exit 1
fi
if [ -e "$legacy_identity" ] || [ -L "$legacy_identity" ]; then
  echo "A private backup identity is present at $legacy_identity. Move it off the server and configure a post-quantum public recipient. Nothing was switched." >&2
  exit 1
fi
if [ -e "$backup_recipient_file" ] || [ -L "$backup_recipient_file" ]; then
  if [ ! -f "$backup_recipient_file" ] || ! mapfile -t recipients < "$backup_recipient_file" ||
    [ "${#recipients[@]}" -ne 1 ] || [[ ! ${recipients[0]} =~ ^age1pq1[0-9a-z]+$ ]]; then
    echo "Expected one post-quantum age recipient (age1pq1...) in $backup_recipient_file. Generate it with age-keygen -pq off the server. Nothing was switched." >&2
    exit 1
  fi
  if ! age_version=$(age --version 2>/dev/null) ||
    [[ ! $age_version =~ ^v?([0-9]{1,8})\.([0-9]{1,8})\.[0-9]+(\+[0-9A-Za-z.-]+)?$ ]] ||
    (( 10#${BASH_REMATCH[1]} < 1 || (10#${BASH_REMATCH[1]} == 1 && 10#${BASH_REMATCH[2]} < 3) )); then
    echo "age 1.3.0 or newer is required to encrypt database backups. Install the verified release from the CoinCraft install guide. Nothing was switched." >&2
    exit 1
  fi
  backup_recipient=${recipients[0]}
  dump_name=db.dump.age
fi

new_tag="" new_id="" prev_id="" ver_before="" ts="" dump_dir="" dump_partial=""

# On any failed exit: drop a half-written dump and the new image's deploy tag (unless it is what latest points to).
cleanup() {
  local rc=$?
  trap - EXIT
  if [ "$rc" -ne 0 ]; then
    [ -z "$dump_partial" ] || rm -rf "$dump_partial"
    if [ -n "$new_tag" ] && [ "$(image_id "$REPO:latest")" != "$new_id" ]; then
      docker rmi "$new_tag" > /dev/null 2>&1 || true
    fi
  fi
  exit "$rc"
}
trap cleanup EXIT
trap 'echo "Interrupted before the switch: nothing was changed." >&2; exit 1' INT TERM HUP

start=$SECONDS
rev=$(git describe --always)
sha=$(git rev-parse --short HEAD)

# 3. Build from the commit, not the working tree.
new_tag="$REPO:deploy-$sha"
git archive HEAD | docker build -f deploy/Dockerfile --build-arg "COINCRAFT_COMMIT=$rev" -t "$new_tag" -
new_id=$(image_id "$new_tag")

# 4. Previous state.
ts=$(date -u +%Y%m%d-%H%M%S)
prev_id=$(image_id "$REPO:latest")
if [ -z "$backup_recipient" ]; then
  echo "No backup recipient configured; writing a plaintext database dump." >&2
  dc up -d --wait db
fi

# 5. Dump before anything is switched.
dump_dir="$STACK/backups/$ts"
mkdir -p "$STACK/backups"
chmod 700 "$STACK/backups"
dump_partial=$(mktemp -d "$STACK/backups/.partial.XXXXXXXX")
if [ -n "$backup_recipient" ]; then
  # Stream directly to age so the deploy never writes a plaintext archive to disk.
  if ! dc exec -T db pg_dump -U coincraft_owner -Fc coincraft | age -r "$backup_recipient" > "$dump_partial/$dump_name"; then
    echo "Encrypted database dump failed. Nothing was switched. Check that the database is running and age can write the backup." >&2
    exit 1
  fi
else
  dc exec -T db pg_dump -U coincraft_owner -Fc coincraft > "$dump_partial/$dump_name" || {
    echo "Database dump failed. Nothing was switched." >&2
    exit 1
  }
fi
if [ ! -s "$dump_partial/$dump_name" ]; then
  echo "Database dump is empty. Nothing was switched." >&2
  exit 1
fi
echo "id: ${prev_id:-none}" > "$dump_partial/image.txt"
[ -z "$prev_id" ] || echo "tag: $REPO:pre-$ts" >> "$dump_partial/image.txt"
echo "$rev" > "$dump_partial/revision.txt"
mv -T "$dump_partial" "$dump_dir"
dump_partial=""

# A failed encrypted backup must leave the running database and rollback tag alone.
if [ -n "$backup_recipient" ]; then
  dc up -d --wait db
fi
ver_before=$(migration_version)
if [ -n "$prev_id" ]; then
  docker tag "$prev_id" "$REPO:pre-$ts"
else
  echo "No $REPO:latest yet (first deploy): there is no rollback image." >&2
fi

# Failure path of the switch (also run on a signal): roll back when no migration ran, else leave the app stopped.
switch_failed() {
  trap '' INT TERM HUP
  local ver_now
  echo "Deploy failed while switching." >&2
  ver_now=$(migration_version)
  if [ -n "$ver_now" ] && [ "$ver_now" = "$ver_before" ] && [ -n "$prev_id" ]; then
    # No migration ran: the old binary still matches the schema.
    docker tag "$prev_id" "$REPO:latest"
    dc up -d --wait --wait-timeout 120 app || { echo "Rollback to $(short "$prev_id") did not become healthy either." >&2; exit 1; }
    echo "Rolled back to $(short "$prev_id") ($REPO:pre-$ts). Migration version unchanged. Dump: $dump_dir/$dump_name" >&2
    exit 1
  fi
  # Migrations may have run (or the version is unknown): never start the old binary on a maybe-newer schema, never restore on its own.
  dc stop app || true
  echo "The app is left stopped. Migration version before: ${ver_before:-unknown}, now: ${ver_now:-unknown}." >&2
  echo "Dump: $dump_dir/$dump_name. Previous image: $([ -n "$prev_id" ] && echo "$REPO:pre-$ts ($(short "$prev_id"))" || echo none)." >&2
  echo "Restoring is a human decision: docs/book/src/operations.md#restore" >&2
  exit 1
}

# 6 + 7. Switch, then wait for the healthcheck (compose --wait fails on unhealthy or timeout).
trap 'echo "Interrupted." >&2; switch_failed' INT TERM HUP
if ! { docker tag "$new_id" "$REPO:latest" &&
  dc stop app &&
  dc run --rm migrate &&
  dc up -d --wait --wait-timeout 120 app; }; then
  switch_failed
fi
trap - INT TERM HUP

# 9. Success.
ver_after=$(migration_version)
echo "Deployed $rev"
echo "  image:     $(short "${prev_id:-none}") -> $(short "$new_id")"
echo "  migration: ${ver_before:-none} -> ${ver_after:-none}"
echo "  dump:      $dump_dir/$dump_name"
echo "  elapsed:   $((SECONDS - start)) s"

# 10. Prune, only $REPO tags and $STACK/backups. A failed removal is a warning: the deploy already succeeded.
prune() {
  local t d
  # Hand-made pre-* tags exist, so rank by image creation time, not by name; this run's pre-$ts is never a candidate and counts as one kept.
  for t in $(docker image ls --format '{{.Tag}}' "$REPO" | grep '^pre-' | grep -vx "pre-$ts" |
    while read -r n; do echo "$(docker image inspect --format '{{.Created}}' "$REPO:$n") $n"; done | sort -r | tail -n +"$KEEP" | cut -d' ' -f2); do
    docker rmi "$REPO:$t" > /dev/null || echo "warning: could not remove $REPO:$t" >&2
  done
  for t in $(docker image ls --format '{{.Tag}}' "$REPO" | grep '^deploy-' | grep -vx "deploy-$sha"); do
    docker rmi "$REPO:$t" > /dev/null || echo "warning: could not remove $REPO:$t" >&2
  done
  for d in $(find "$STACK/backups" -mindepth 1 -maxdepth 1 -type d -name '[0-9]*-[0-9]*' | sort -r | tail -n +$((KEEP + 1))); do
    rm -rf "$d" || echo "warning: could not remove $d" >&2
  done
  # Dumps interrupted by a kill leave .partial.*; the lock is held and this run's dump is already renamed. -type d does not follow symlinks.
  while IFS= read -r -d '' d; do
    rm -rf -- "$d" || echo "warning: could not remove $d" >&2
  done < <(find "$STACK/backups" -mindepth 1 -maxdepth 1 -type d -name '.partial.*' -print0)
}
prune || echo "warning: prune did not finish" >&2
