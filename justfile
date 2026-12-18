set dotenv-load

# Gate command (needs port 8088 free for e2e: stop `just dev-api` first): every change must pass this.
check: db-up migrate fmt lint test audit e2e

# One-time: dev secrets in .env and .secrets/ (both gitignored).
setup:
    git config core.hooksPath .githooks
    test -f .env || { umask 077; p=$(openssl rand -hex 24); printf 'PG_DEV_PASSWORD=%s\nDATABASE_URL=postgres://coincraft:%s@127.0.0.1:5433/coincraft\n' "$p" "$p" > .env; }
    mkdir -p .secrets && chmod 700 .secrets
    test -f .secrets/kek || { umask 077; printf '1:%s\n' "$(openssl rand -base64 32)" > .secrets/kek; }
    test -f .secrets/pepper || { umask 077; openssl rand -base64 48 > .secrets/pepper; }
    grep -q '^COINCRAFT_KEK_FILE=' .env || printf 'COINCRAFT_KEK_FILE=%s/.secrets/kek\nCOINCRAFT_PEPPER_FILE=%s/.secrets/pepper\n' "$PWD" "$PWD" >> .env
    test -f .secrets/db_app_password || { umask 077; openssl rand -hex 24 > .secrets/db_app_password; }
    grep -q '^COINCRAFT_DB_APP_PASSWORD_FILE=' .env || printf 'COINCRAFT_DB_APP_PASSWORD_FILE=%s/.secrets/db_app_password\n' "$PWD" >> .env
    grep -q '^COINCRAFT_ATTACHMENT_DIR=' .env || printf 'COINCRAFT_ATTACHMENT_DIR=%s/.data/attachments\n' "$PWD" >> .env
    grep -q '^E2E_ADMIN_PASSWORD=' .env || printf 'E2E_ADMIN_PASSWORD=%s\n' "$(openssl rand -base64 24)" >> .env
    cd frontend && pnpm install

# Leak check (PII, keys, forbidden files, source name). MODE: staged | range <git log-opts>. Hooks in .githooks call this.
leak-check mode="staged" *opts:
    scripts/leak-check {{mode}} {{opts}}

leak-check-selftest:
    scripts/leak-check-selftest

# sqlx macros compile-check against the dev DB, so it must be migrated first.
# The app role's password comes from .secrets/ and goes in over stdin (never argv).
# It must stay hex-only (openssl rand -hex): it is interpolated into the SQL text.
migrate:
    cd backend && sqlx migrate run --source migrations
    pw=$(cat "$COINCRAFT_DB_APP_PASSWORD_FILE") && test -n "$pw" && printf "ALTER ROLE coincraft_app PASSWORD '%s';\n" "$pw" | docker compose -f compose.dev.yml exec -T db psql -q -v ON_ERROR_STOP=1 -U coincraft -d coincraft

db-up:
    docker compose -f compose.dev.yml up -d --wait

fmt:
    cd backend && cargo fmt --check

# Also regenerates the OpenAPI spec and TS schema: a stale committed copy fails the diff.
lint:
    cd backend && cargo clippy --all-targets -- -D warnings
    cd backend && cargo run -q --bin coincraft-cli -- openapi > ../frontend/src/lib/api/openapi.json.tmp && mv ../frontend/src/lib/api/openapi.json.tmp ../frontend/src/lib/api/openapi.json
    cd frontend && pnpm -s gen:api && pnpm check
    git diff --exit-code -- frontend/src/lib/api
    cd backend && cargo sqlx prepare --workspace --check

# Offline query data for the Docker build (deploy/Dockerfile); lint fails when it is stale.
sqlx-prepare:
    cd backend && cargo sqlx prepare --workspace

test:
    cd backend && cargo test

audit:
    cd backend && cargo deny check && cargo audit
    cd frontend && pnpm audit

e2e:
    cd frontend && pnpm exec playwright test

# Regenerates the book screenshots (see docs/book/src/contributing.md); same prerequisites as e2e.
docs-shots dir="../docs/book/src/images":
    cd frontend && set -a && . ../.env && set +a && DOCS_SHOTS={{dir}} pnpm exec playwright test e2e/docs-shots.e2e.ts --project=desktop

# Dev servers: backend on :8088, vite on :5173 proxying /api.
dev-api:
    cd backend && cargo run

dev-ui:
    cd frontend && pnpm dev

# Build the documentation site into docs/book/book (needs mdbook installed).
docs:
    mdbook build docs/book

# Dev admin: `printf "%s\n" "$PW" | just dev-admin you@example.com` (password on stdin; just loads .env).
dev-admin email:
    cd backend && cargo run -q --bin coincraft-cli -- create-admin --email {{email}} --if-missing

# TLS to PostgreSQL: disposable-container tests (docker, ports 45100-45999, containers dbtls-*).
test-db-tls:
    deploy/test-db-tls.sh

# Encrypted deploy dumps: age plus one disposable PostgreSQL 17 container (docker, age >= 1.3).
test-backup:
    deploy/test-backup.sh

# Safe upgrade of the running stack in $COINCRAFT_STACK: build main, dump, migrate, switch, roll back if it fails.
deploy:
    deploy/deploy.sh
