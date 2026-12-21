#!/bin/sh
# Builds and installs the Apatracode terminal UI (apatra) from source on Linux.
# Usage: install.sh [ref]   (ref is "main" or a tag such as v0.2.0; default main)
set -eu

repo="tribeg869-techw/apatracode"
ref="${1:-${APATRACODE_VERSION:-main}}"
install_dir="${APATRACODE_INSTALL_DIR:-}"

case "$ref" in
  -h|--help)
    echo "Usage: install.sh [ref]"
    echo "Builds apatra from source and installs it to ~/.local/bin (or /usr/local/bin as root)."
    echo "ref defaults to main; use a tag such as v0.2.0 to pin a release source."
    echo "Environment: APATRACODE_VERSION, APATRACODE_INSTALL_DIR"
    exit 0
    ;;
  -*)
    echo "unknown option: $ref" >&2
    exit 2
    ;;
esac

if [ "$(uname -s)" != "Linux" ]; then
  echo "install.sh supports Linux right now (detected $(uname -s))." >&2
  echo "On Windows use install.ps1; otherwise build from source with cargo." >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo was not found. Install Rust from https://rustup.rs, then rerun install.sh." >&2
  exit 1
fi

if command -v curl >/dev/null 2>&1; then
  download() { curl -fsSL --retry 3 -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
  download() { wget -q -O "$2" "$1"; }
else
  echo "curl or wget is required to download the source archive." >&2
  exit 1
fi

case "$ref" in
  main) url="https://github.com/$repo/archive/refs/heads/main.tar.gz" ;;
  *) url="https://github.com/$repo/archive/refs/tags/$ref.tar.gz" ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM
mkdir -p "$tmp/src"
download "$url" "$tmp/src.tar.gz"
tar -xzf "$tmp/src.tar.gz" -C "$tmp/src"
project="$(find "$tmp/src" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
if [ -z "$project" ] || [ ! -f "$project/Cargo.toml" ]; then
  echo "source archive did not contain the workspace." >&2
  exit 1
fi

echo "Building apatra from $ref..."
(cd "$project" && cargo build --release --locked -p apatracode-cli)
binary="$project/target/release/apatra"
if [ ! -x "$binary" ]; then
  echo "build did not produce target/release/apatra." >&2
  exit 1
fi

if [ -z "$install_dir" ]; then
  if [ "$(id -u)" -eq 0 ]; then
    install_dir="/usr/local/bin"
  else
    if [ -z "${HOME:-}" ]; then
      echo "HOME is not set; pass APATRACODE_INSTALL_DIR." >&2
      exit 1
    fi
    install_dir="$HOME/.local/bin"
  fi
fi
mkdir -p "$install_dir"
temporary="$install_dir/.apatra.tmp.$$"
cp "$binary" "$temporary"
chmod 0755 "$temporary"
mv -f "$temporary" "$install_dir/apatra"

"$install_dir/apatra" --version
case ":$PATH:" in
  *":$install_dir:"*) ;;
  *)
    echo "Note: $install_dir is not on PATH. Add it with:"
    echo "  export PATH=\"$install_dir:\$PATH\""
    ;;
esac
echo "Installed apatra from $ref to $install_dir/apatra"
