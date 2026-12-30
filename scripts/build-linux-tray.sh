#!/usr/bin/env bash
# Builds `skein-tray` for Linux x64, for a release made without GitHub Actions.
# It needs GTK and a C library that is not newer than the one of its users, so it is built in a
# container with Ubuntu 22.04 (glibc 2.35). The computer itself only needs Docker.
#
#   ./scripts/build-linux-tray.sh <folder>
#
# The first time it downloads Ubuntu, GTK and Rust into the container. Later runs only build.

set -euo pipefail

NEWEST_GLIBC=2.35
OUT="${1:-}"
if [[ -z "$OUT" || "$OUT" == -* ]]; then
  sed -n '2,9p' "$0" | cut -c3- >&2
  exit 1
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$OUT"

DOCKER_BUILDKIT=1 docker build --platform linux/amd64 --build-arg NEWEST_GLIBC="$NEWEST_GLIBC" \
  --output "type=local,dest=$OUT" -f - "$ROOT" <<'DOCKERFILE'
FROM ubuntu:22.04 AS build
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl pkg-config libgtk-3-dev libwebkit2gtk-4.1-dev
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
# The same as in build-release-local.sh: no folder of the builder in a release file.
ENV PATH=/root/.cargo/bin:$PATH RUSTFLAGS=--remap-path-prefix=/root=/build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY config ./config
ARG NEWEST_GLIBC
RUN --mount=type=cache,target=/root/.cargo/registry --mount=type=cache,target=/src/target,id=skein-tray-jammy \
    set -e; \
    cargo test --release --locked -p skein-tray; \
    cargo build --release --locked -p skein-tray; \
    strip -o /skein-tray target/release/skein-tray; \
    if grep -aqF /root/ /skein-tray; then echo "ERROR: it still names the folder /root" >&2; exit 1; fi; \
    needs=$(objdump -T /skein-tray | grep -o 'GLIBC_[0-9.]*' | sort -V | tail -1); \
    echo "newest C library it asks for: $needs"; \
    test "$(printf '%s\n' "$needs" "GLIBC_$NEWEST_GLIBC" | sort -V | tail -1)" = "GLIBC_$NEWEST_GLIBC"

FROM scratch
COPY --from=build /skein-tray /skein-tray
DOCKERFILE

ls -l "$OUT/skein-tray"
sha256sum "$OUT/skein-tray" 2>/dev/null || shasum -a 256 "$OUT/skein-tray"
