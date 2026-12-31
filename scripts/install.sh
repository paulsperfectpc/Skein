#!/bin/sh
# Installs the Skein CLI for the current user on macOS or Linux. No root needed.
#   curl -fsSL https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.sh | sh
# Options: SKEIN_VERSION=3.0.2  SKEIN_INSTALL_DIR=~/bin  SKEIN_DOWNLOAD_URL=<mirror of a release>
set -eu

fail() {
  echo "skein install: $*" >&2
  exit 1
}

main() {
  case "$(uname -s)" in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    *) fail "this script supports macOS and Linux. On Windows, use scripts/install.ps1." ;;
  esac
  case "$(uname -m)" in
    arm64 | aarch64) arch=arm64 ;;
    x86_64 | amd64) arch=x64 ;;
    *) fail "no prebuilt binary for $(uname -m)" ;;
  esac
  asset="skein-$os-$arch.tar.gz"
  releases=https://github.com/paulsperfectpc/Skein/releases
  if [ -n "${SKEIN_VERSION:-}" ]; then
    url="$releases/download/v${SKEIN_VERSION#v}"
  else
    url="$releases/latest/download"
  fi
  url="${SKEIN_DOWNLOAD_URL:-$url}"
  case "$url" in https://*) ;; *) fail "SKEIN_DOWNLOAD_URL must start with https://" ;; esac
  dir="${SKEIN_INSTALL_DIR:-$HOME/.local/bin}"

  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  echo "Downloading $asset"
  curl --proto '=https' --tlsv1.2 -fsSL "$url/$asset" -o "$tmp/$asset" || fail "could not download $url/$asset"
  curl --proto '=https' --tlsv1.2 -fsSL "$url/SHA256SUMS.txt" -o "$tmp/sums" || fail "could not download the checksums"

  want="$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1 }' "$tmp/sums")"
  if command -v sha256sum >/dev/null; then
    got="$(sha256sum "$tmp/$asset")"
  else
    got="$(shasum -a 256 "$tmp/$asset")"
  fi
  [ -n "$want" ] && [ "${got%% *}" = "$want" ] || fail "checksum mismatch for $asset. Nothing was installed."

  tar -xzf "$tmp/$asset" -C "$tmp"
  mkdir -p "$dir"
  # Moving into place keeps a running skein alive, which overwriting would not.
  for program in skein skein-tray; do
    [ -f "$tmp/$program" ] || continue # releases before the icon
    mv "$tmp/$program" "$dir/$program.new"
    chmod 755 "$dir/$program.new"
    mv -f "$dir/$program.new" "$dir/$program"
  done

  echo "Installed $("$dir/skein" --version) to $dir/skein"
  case ":$PATH:" in
    *":$dir:"*) ;;
    *) echo "Add it to your PATH: export PATH=\"$dir:\$PATH\"" ;;
  esac
  # A worker that is on reads the program once, when it starts. The new program starts it again, unless an agent is
  # working right now. A version from before 3.0.2 does not know the command.
  if restarted="$("$dir/skein" runner restart 2>&1)"; then
    [ -z "$restarted" ] || echo "$restarted"
  elif [ -f "$HOME/Library/LaunchAgents/dev.skein.runner.plist" ] || [ -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/skein-runner.service" ]; then
    echo "The worker still runs the version from before: $restarted"
    echo "Restart it when your agents are done: skein runner off && skein runner on"
  fi
  if [ -f "$dir/skein-tray" ]; then
    echo "Show Skein next to the clock: skein tray"
  fi
  command -v nats-server >/dev/null ||
    echo "Optional: install nats-server for instant delivery. Without it, Skein uses HTTP."
  echo "Start your own Hub: skein up"
  echo "Or connect to one: skein login <address> <code>   (the Hub shows this line in Settings, Computers)"
  echo "Then connect your AI tools: skein install"
}

main
