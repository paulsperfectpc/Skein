#!/usr/bin/env bash
# Builds Skein multi-OS release binaries locally (zero GitHub Actions required!)
# and optionally uploads them straight to GitHub Releases via REST API.
#
# Examples:
#   ./scripts/build-release-local.sh --tag v3.0.2
#   ./scripts/build-release-local.sh --tag v3.0.2 --targets macos
#   GITHUB_TOKEN=ghp_... ./scripts/build-release-local.sh --tag v3.0.2 --publish
#
# Requirements:
#   - Node 22+ & npm (builds embedded web/dist UI)
#   - Rust toolchain + rustup targets
#   - For cross-compiling Linux/Windows from macOS: `brew install zig cargo-zigbuild`

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TAG=""
TARGETS="all"
OUT_DIR="$ROOT/dist"
PUBLISH="false"
SKIP_WEB="false"
REPO="${SKEIN_GITHUB_REPO:-paulsperfectpc/Skein}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --tag) TAG="$2"; shift 2 ;;
    --targets) TARGETS="$2"; shift 2 ;;
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    --repo) REPO="$2"; shift 2 ;;
    --publish) PUBLISH="true"; shift ;;
    --skip-web) SKIP_WEB="true"; shift ;;
    -h|--help)
      sed -n '2,15p' "$0"
      exit 0
      ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

if [[ -z "$TAG" ]]; then
  VER="$(awk -F'"' '/^version =/{print $2; exit}' "$ROOT/Cargo.toml")"
  TAG="v${VER}"
fi
[[ "$TAG" == v* ]] || TAG="v${TAG}"

cd "$ROOT"
mkdir -p "$OUT_DIR"

# Everybody can read what is in a release: no home folder of the person who built it.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
export CARGO_ZIGBUILD_CACHE_DIR="${CARGO_ZIGBUILD_CACHE_DIR:-/tmp/skein-zigbuild}"

echo "==> Skein Local Release Builder ($TAG | targets=$TARGETS)"

if [[ "$SKIP_WEB" != "true" ]]; then
  echo "==> [1/4] Building embedded Web UI (web/dist)..."
  (cd "$ROOT/web" && npm ci --no-audit --no-fund && npm run build)
fi

HOST_OS="$(uname -s)"
HOST_ARCH="$(uname -m)"

have_cmd() { command -v "$1" >/dev/null 2>&1; }

sha256_file() {
  if have_cmd sha256sum; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

ensure_rust_target() {
  local base_target="$1"
  if ! rustup target list --installed | grep -qx "$base_target"; then
    echo "    Installing rustup target $base_target..."
    rustup target add "$base_target"
  fi
}

build_one() {
  local name="$1"
  local cargo_target="$2"
  local base_target="${cargo_target%%.*}"
  local kind="$3" # tar | zip
  local use_zig="$4" # yes | no

  ensure_rust_target "$base_target"
  echo "==> Building $name ($cargo_target)..."
  if [[ "$use_zig" == "yes" ]]; then
    if ! have_cmd cargo-zigbuild || ! have_cmd zig; then
      echo "ERROR: cross-compiling $name requires zig + cargo-zigbuild (macOS: brew install zig cargo-zigbuild)" >&2
      exit 1
    fi
    cargo zigbuild --release --locked --bin skein --features skein-hub/embed-ui --target "$cargo_target"
    if [[ "$base_target" == *windows* ]]; then
      cargo zigbuild --release --locked -p skein-tray --target "$cargo_target"
    else
      echo "    NOTE: without skein-tray. Its Linux build needs GTK: ./scripts/build-linux-tray.sh <folder> makes it, with Docker."
    fi
  else
    cargo build --release --locked --bin skein --features skein-hub/embed-ui --target "$base_target"
    if [[ "$base_target" == *linux* ]] && ! pkg-config --exists webkit2gtk-4.1 2>/dev/null; then
      echo "    NOTE: without skein-tray. It needs libgtk-3-dev and libwebkit2gtk-4.1-dev."
    else
      cargo build --release --locked -p skein-tray --target "$base_target"
    fi
  fi

  if grep -aqF "$HOME/" "$ROOT/target/$base_target/release/"skein{,-tray}{,.exe} 2>/dev/null; then
    echo "ERROR: $name still names the folder $HOME" >&2
    exit 1
  fi

  local stage
  stage="$(mktemp -d)"
  cp "$ROOT/LICENSE" "$ROOT/README.md" "$stage/"

  if [[ "$kind" == "zip" ]]; then
    cp "$ROOT/target/$base_target/release/skein.exe" "$ROOT/target/$base_target/release/skein-tray.exe" "$stage/"
    # Built with the GNU tools, the icon's window needs this file next to it.
    find "$ROOT/target/$base_target/release/build" -path '*/x64/WebView2Loader.dll' -exec cp {} "$stage/" \; -quit
    [[ -f "$stage/WebView2Loader.dll" ]] || { echo "ERROR: WebView2Loader.dll not found" >&2; exit 1; }
    rm -f "$OUT_DIR/$name.zip"
    (cd "$stage" && zip -q "$OUT_DIR/$name.zip" *)
    echo "    Packaged $OUT_DIR/$name.zip"
  else
    cp "$ROOT/target/$base_target/release/skein" "$stage/skein"
    chmod 755 "$stage/skein"
    if [[ "$HOST_OS" == "Darwin" && "$base_target" == *apple-darwin* && ( "$HOST_ARCH" == "arm64" && "$base_target" == "aarch64-apple-darwin" || "$HOST_ARCH" == "x86_64" && "$base_target" == "x86_64-apple-darwin" ) ]]; then
      "$stage/skein" --version
    elif [[ "$HOST_OS" == "Linux" && "$HOST_ARCH" == "x86_64" && "$base_target" == "x86_64-unknown-linux-gnu" ]]; then
      "$stage/skein" --version
    elif [[ "$HOST_OS" == "Linux" && "$HOST_ARCH" == "aarch64" && "$base_target" == "aarch64-unknown-linux-gnu" ]]; then
      "$stage/skein" --version
    fi
    rm -f "$OUT_DIR/$name.tar.gz"
    if [[ -f "$ROOT/target/$base_target/release/skein-tray" ]]; then
      cp "$ROOT/target/$base_target/release/skein-tray" "$stage/"
    fi
    # Without the name and number of the account that built it.
    if tar --version 2>/dev/null | grep -q bsdtar; then
      tar --uid 0 --gid 0 --uname root --gname root -czf "$OUT_DIR/$name.tar.gz" -C "$stage" .
    else
      tar --owner=0 --group=0 --numeric-owner -czf "$OUT_DIR/$name.tar.gz" -C "$stage" .
    fi
    echo "    Packaged $OUT_DIR/$name.tar.gz"
  fi
  rm -rf "$stage"
}

echo "==> [2/4] Compiling requested target(s)..."
IFS=',' read -ra LIST <<< "$TARGETS"
for item in "${LIST[@]}"; do
  case "$item" in
    all)
      if [[ "$HOST_OS" == "Darwin" ]]; then
        build_one "skein-macos-arm64" "aarch64-apple-darwin" "tar" "no"
        build_one "skein-macos-x64" "x86_64-apple-darwin" "tar" "no"
        build_one "skein-linux-x64" "x86_64-unknown-linux-gnu.2.35" "tar" "yes"
        build_one "skein-linux-arm64" "aarch64-unknown-linux-gnu.2.35" "tar" "yes"
        build_one "skein-windows-x64" "x86_64-pc-windows-gnu" "zip" "yes"
      elif [[ "$HOST_OS" == "Linux" ]]; then
        if [[ "$HOST_ARCH" == "x86_64" ]]; then
          build_one "skein-linux-x64" "x86_64-unknown-linux-gnu" "tar" "no"
          build_one "skein-linux-arm64" "aarch64-unknown-linux-gnu.2.35" "tar" "yes"
        else
          build_one "skein-linux-arm64" "aarch64-unknown-linux-gnu" "tar" "no"
          build_one "skein-linux-x64" "x86_64-unknown-linux-gnu.2.35" "tar" "yes"
        fi
        build_one "skein-windows-x64" "x86_64-pc-windows-gnu" "zip" "yes"
        echo "    NOTE: macOS binaries require an Apple SDK host (run --targets macos on a Mac)."
      else
        echo "ERROR: Run --targets current on this OS ($HOST_OS)." >&2
        exit 1
      fi
      ;;
    macos)
      build_one "skein-macos-arm64" "aarch64-apple-darwin" "tar" "no"
      build_one "skein-macos-x64" "x86_64-apple-darwin" "tar" "no"
      ;;
    macos-arm64)
      build_one "skein-macos-arm64" "aarch64-apple-darwin" "tar" "no"
      ;;
    macos-x64)
      build_one "skein-macos-x64" "x86_64-apple-darwin" "tar" "no"
      ;;
    linux)
      build_one "skein-linux-x64" "x86_64-unknown-linux-gnu.2.35" "tar" "yes"
      build_one "skein-linux-arm64" "aarch64-unknown-linux-gnu.2.35" "tar" "yes"
      ;;
    linux-x64)
      build_one "skein-linux-x64" "x86_64-unknown-linux-gnu.2.35" "tar" "$( [[ "$HOST_OS" == "Linux" && "$HOST_ARCH" == "x86_64" ]] && echo no || echo yes )"
      ;;
    linux-arm64)
      build_one "skein-linux-arm64" "aarch64-unknown-linux-gnu.2.35" "tar" "$( [[ "$HOST_OS" == "Linux" && "$HOST_ARCH" == "aarch64" ]] && echo no || echo yes )"
      ;;
    windows|windows-x64)
      build_one "skein-windows-x64" "x86_64-pc-windows-gnu" "zip" "yes"
      ;;
    current)
      if [[ "$HOST_OS" == "Darwin" && "$HOST_ARCH" == "arm64" ]]; then
        build_one "skein-macos-arm64" "aarch64-apple-darwin" "tar" "no"
      elif [[ "$HOST_OS" == "Darwin" ]]; then
        build_one "skein-macos-x64" "x86_64-apple-darwin" "tar" "no"
      elif [[ "$HOST_OS" == "Linux" && "$HOST_ARCH" == "aarch64" ]]; then
        build_one "skein-linux-arm64" "aarch64-unknown-linux-gnu" "tar" "no"
      else
        build_one "skein-linux-x64" "x86_64-unknown-linux-gnu" "tar" "no"
      fi
      ;;
    *)
      echo "ERROR: unknown target preset '$item' (use all|macos|linux|windows|current)" >&2
      exit 1
      ;;
  esac
done

echo "==> [3/4] Writing SHA256SUMS.txt & skein-packaging.zip..."
(
  cd "$OUT_DIR"
  rm -f SHA256SUMS.txt skein-packaging.zip
  shopt -s nullglob
  archives=(skein-macos-*.tar.gz skein-linux-*.tar.gz skein-windows-*.zip)
  if [[ ${#archives[@]} -eq 0 ]]; then
    echo "ERROR: no binary archives produced in $OUT_DIR" >&2
    exit 1
  fi
  sha256_file "${archives[@]}" > SHA256SUMS.txt
  cat SHA256SUMS.txt
)

if grep -q "skein-windows-x64.zip" "$OUT_DIR/SHA256SUMS.txt"; then
  pkg_tmp="$(mktemp -d)"
  cp -R "$ROOT/packaging" "$pkg_tmp/packaging"
  python3 "$ROOT/scripts/update_packaging.py" "$TAG" "$OUT_DIR/SHA256SUMS.txt" "$pkg_tmp/packaging"
  (cd "$pkg_tmp" && zip -qr "$OUT_DIR/skein-packaging.zip" packaging)
  rm -rf "$pkg_tmp"
  echo "    Packaged $OUT_DIR/skein-packaging.zip"
else
  echo "    Skipped skein-packaging.zip (skein-windows-x64.zip not in this build set)."
fi

if [[ "$PUBLISH" == "true" ]]; then
  echo "==> [4/4] Publishing $TAG to GitHub Releases ($REPO)..."
  python3 "$ROOT/scripts/publish-github-release.py" "$TAG" "$OUT_DIR" --repo "$REPO"
else
  echo "==> [4/4] Local release artifacts ready in $OUT_DIR/"
  echo "    Publish via CLI:  GITHUB_TOKEN=ghp_... python3 scripts/publish-github-release.py $TAG $OUT_DIR"
  echo "    Or drag-and-drop: https://github.com/$REPO/releases/new?tag=$TAG"
fi
