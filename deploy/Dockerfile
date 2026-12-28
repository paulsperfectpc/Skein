# syntax=docker/dockerfile:1.7
# Skein — Multi-stage production build (Vite/Preact Web UI + Rust skein binary)
# Build from repository root:
#   docker build -f deploy/Dockerfile -t skein-hub:latest .

# -----------------------------------------------------------------------------
# Stage 1: Build the embedded Preact + Vite dashboard -> web/dist
# -----------------------------------------------------------------------------
FROM node:22-bookworm-slim AS web-builder
WORKDIR /src/web

COPY web/package.json web/package-lock.json* ./
RUN if [ -f package-lock.json ]; then npm ci --no-audit --no-fund; else npm install --no-audit --no-fund; fi

COPY web/ ./
RUN npm run build

# -----------------------------------------------------------------------------
# Stage 2: Build the single Rust `skein` binary with embedded web assets
# -----------------------------------------------------------------------------
FROM rust:1-bookworm AS rust-builder
WORKDIR /src

# Build dependencies for bundled SQLCipher (vendored OpenSSL needs perl) & zstd
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    perl \
    build-essential \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY config ./config
COPY --from=web-builder /src/web/dist ./web/dist

RUN cargo build --release --locked --bin skein --features skein-hub/embed-ui \
    && strip /src/target/release/skein

# -----------------------------------------------------------------------------
# Stage 3: Minimal runtime image
# -----------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /var/lib/skein skein \
    && mkdir -p /var/lib/skein/scratch /var/lib/skein-keys /etc/skein \
    && chmod 700 /var/lib/skein-keys \
    && chown -R skein:skein /var/lib/skein /var/lib/skein-keys /etc/skein

COPY --from=rust-builder /src/target/release/skein /usr/local/bin/skein
COPY --from=rust-builder /src/config/skein.example.toml /etc/skein/skein.example.toml

USER skein
WORKDIR /var/lib/skein

ENV SKEIN_HTTP_ADDR=0.0.0.0:8787 \
    SKEIN_NATS_URL=nats://nats:4222 \
    SKEIN_DATA_DIR=/var/lib/skein \
    SKEIN_KEY_DIR=/var/lib/skein-keys \
    SKEIN_SCRATCH_DIR=/var/lib/skein/scratch \
    SKEIN_SCRATCH_MAX_SIZE=2GiB \
    SKEIN_SCRATCH_TTL_SECS=259200 \
    SKEIN_WIRE_TIER=T1 \
    SKEIN_AUTO_SPILL=true \
    SKEIN_SECURITY_MODE=strict \
    RUST_LOG=info,skein_hub=info

EXPOSE 8787

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=5 \
    CMD curl -fsS http://127.0.0.1:8787/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/skein"]
CMD ["up", "--no-nats"]
