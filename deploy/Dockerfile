# Build from the repo root: docker build -f deploy/Dockerfile --build-arg COINCRAFT_COMMIT=$(git describe --always --dirty) .
FROM node:24-trixie-slim AS web
RUN corepack enable
WORKDIR /src/frontend
COPY frontend/package.json frontend/pnpm-lock.yaml frontend/pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile
COPY frontend/ ./
RUN pnpm exec vite build

FROM rust:1.99-trixie AS api
# sqlx macros read the committed backend/.sqlx instead of a database.
ENV SQLX_OFFLINE=true
# Shown by /api/health and in Configuración; the build context has no .git.
ARG COINCRAFT_COMMIT=dev
ENV COINCRAFT_COMMIT=$COINCRAFT_COMMIT
WORKDIR /src/backend
# build.rs embeds the installed version's section (../CHANGELOG.md) for the About tab.
COPY CHANGELOG.md /src/CHANGELOG.md
COPY backend/ ./
RUN cargo build --release --locked --bins

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /nonexistent --shell /usr/sbin/nologin coincraft \
 && install -d -o coincraft -g coincraft -m 700 /data/attachments
COPY --from=api /src/backend/target/release/coincraft /src/backend/target/release/coincraft-cli /usr/local/bin/
COPY --from=web /src/frontend/build /app/static
ENV BIND=0.0.0.0:8088 STATIC_DIR=/app/static COINCRAFT_ATTACHMENT_DIR=/data/attachments
USER coincraft
EXPOSE 8088
CMD ["coincraft"]
