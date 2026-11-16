#!/usr/bin/env bash
# One-command upgrade of a running stack: build HEAD of main, dump the DB, migrate, switch, roll back on failure.
# Docs: docs/book/src/install.md ("Upgrades"). Run from the repo root (`just deploy`).
set -euo pipefail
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

start=$SECONDS
rev=$(git describe --always)
sha=$(git rev-parse --short HEAD)

# 3. Build from the commit, not the working tree.
git archive HEAD | docker build -f deploy/Dockerfile --build-arg "COINCRAFT_COMMIT=$rev" -t "$REPO:deploy-$sha" -
new_id=$(image_id "$REPO:deploy-$sha")

# 4. Previous state.
ts=$(date -u +%Y%m%d-%H%M%S)
prev_id=$(image_id "$REPO:latest")
if [ -n "$prev_id" ]; then
  docker tag "$prev_id" "$REPO:pre-$ts"
else
  echo "No $REPO:latest yet (first deploy): there is no rollback image." >&2
fi
dc up -d --wait db
ver_before=$(migration_version)

# 5. Dump before anything is switched.
dump_dir="$STACK/backups/$ts"
mkdir -p "$dump_dir"
chmod 700 "$STACK/backups" "$dump_dir"
if ! dc exec -T db pg_dump -U coincraft_owner -Fc coincraft > "$dump_dir/db.dump" || [ ! -s "$dump_dir/db.dump" ]; then
  echo "Database dump failed. Nothing was switched: the app and database are unchanged ($REPO:deploy-$sha is built but not live)." >&2
  exit 1
fi
echo "id: ${prev_id:-none}" > "$dump_dir/image.txt"
[ -z "$prev_id" ] || echo "tag: $REPO:pre-$ts" >> "$dump_dir/image.txt"
echo "$rev" > "$dump_dir/revision.txt"

# 6 + 7. Switch, then wait for the healthcheck (compose --wait fails on unhealthy or timeout).
switch() {
  docker tag "$new_id" "$REPO:latest" &&
    dc stop app &&
    dc run --rm migrate &&
    dc up -d --wait --wait-timeout 120 app
}
if ! switch; then
  echo "Deploy failed while switching." >&2
  ver_now=$(migration_version)
  if [ -n "$ver_now" ] && [ "$ver_now" = "$ver_before" ] && [ -n "$prev_id" ]; then
    # No migration ran: the old binary still matches the schema.
    docker tag "$prev_id" "$REPO:latest"
    dc up -d --wait --wait-timeout 120 app || { echo "Rollback to $(short "$prev_id") did not become healthy either." >&2; exit 1; }
    echo "Rolled back to $(short "$prev_id") ($REPO:pre-$ts). Migration version unchanged. Dump: $dump_dir" >&2
    exit 1
  fi
  # Migrations may have run (or the version is unknown): never start the old binary on a maybe-newer schema, never restore on its own.
  dc stop app || true
  echo "The app is left stopped. Migration version before: ${ver_before:-unknown}, now: ${ver_now:-unknown}." >&2
  echo "Dump: $dump_dir/db.dump. Previous image: $([ -n "$prev_id" ] && echo "$REPO:pre-$ts ($(short "$prev_id"))" || echo none)." >&2
  echo "Restoring is a human decision: docs/book/src/operations.md#restore" >&2
  exit 1
fi

# 9. Success.
ver_after=$(migration_version)
echo "Deployed $rev"
echo "  image:     $(short "${prev_id:-none}") -> $(short "$new_id")"
echo "  migration: ${ver_before:-none} -> ${ver_after:-none}"
echo "  dump:      $dump_dir"
echo "  elapsed:   $((SECONDS - start)) s"

# 10. Prune, only $REPO tags and $STACK/backups.
docker image ls --format '{{.Tag}}' "$REPO" | { grep '^pre-' || true; } | sort -r | tail -n +$((KEEP + 1)) | while read -r t; do docker rmi "$REPO:$t" > /dev/null; done
docker image ls --format '{{.Tag}}' "$REPO" | { grep '^deploy-' || true; } | { grep -vx "deploy-$sha" || true; } | while read -r t; do docker rmi "$REPO:$t" > /dev/null; done
find "$STACK/backups" -mindepth 1 -maxdepth 1 -type d -name '[0-9]*-[0-9]*' | sort -r | tail -n +$((KEEP + 1)) | while read -r d; do rm -rf "$d"; done
