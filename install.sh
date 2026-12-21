#!/bin/sh
# Installs the Apatracode terminal UI (apatra) on Linux x86_64 from GitHub releases.
# Usage: install.sh [tag]   (tag defaults to the latest release, e.g. v0.1.0)
set -eu

repo="tribeg869-techw/apatracode"
version_arg="${1:-${APATRACODE_VERSION:-}}"
install_dir="${APATRACODE_INSTALL_DIR:-}"

case "$version_arg" in
  -h|--help)
    echo "Usage: install.sh [tag]"
    echo "Installs apatra to ~/.local/bin (or /usr/local/bin as root)."
    echo "Environment: APATRACODE_VERSION, APATRACODE_INSTALL_DIR"
    exit 0
    ;;
  -*)
    echo "unknown option: $version_arg" >&2
    exit 2
    ;;
esac

os="$(uname -s)"
arch="$(uname -m)"
if [ "$os" != "Linux" ]; then
  echo "install.sh only publishes Linux x86_64 builds right now (detected $os $arch)." >&2
  echo "Build from source or download an artifact from https://github.com/$repo/releases." >&2
  exit 1
fi
case "$arch" in
  x86_64|amd64) ;;
  *)
    echo "no prebuilt binary for architecture $arch (only Linux x86_64 is published)." >&2
    exit 1
    ;;
esac

if command -v curl >/dev/null 2>&1; then
  download() { curl -fsSL --retry 3 -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
  download() { wget -q -O "$2" "$1"; }
else
  echo "curl or wget is required to download Apatracode." >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

if [ -z "$version_arg" ]; then
  download "https://api.github.com/repos/$repo/releases/latest" "$tmp/latest.json"
  version_arg="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp/latest.json" | head -n 1)"
  if [ -z "$version_arg" ]; then
    echo "could not determine the latest release tag; pass one explicitly, e.g. install.sh v0.1.0" >&2
    exit 1
  fi
fi
case "$version_arg" in
  v*) tag="$version_arg" ;;
  *) tag="v$version_arg" ;;
esac
version="${tag#v}"

base="https://github.com/$repo/releases/download/$tag"
asset="apatracode-$version-linux-x86_64.tar.zst"
download "$base/$asset" "$tmp/$asset"
download "$base/SHA256SUMS" "$tmp/SHA256SUMS"

if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/$asset" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')"
else
  echo "sha256sum or shasum is required to verify $asset." >&2
  exit 1
fi
expected="$(awk -v name="$asset" '$2 == name { print $1; exit }' "$tmp/SHA256SUMS")"
if [ -z "$expected" ]; then
  echo "SHA256SUMS has no entry for $asset." >&2
  exit 1
fi
if [ "$actual" != "$expected" ]; then
  echo "checksum mismatch for $asset." >&2
  exit 1
fi

if tar --zstd -tf "$tmp/$asset" >/dev/null 2>&1; then
  tar --zstd -xf "$tmp/$asset" -C "$tmp"
elif command -v zstd >/dev/null 2>&1; then
  zstd -dc "$tmp/$asset" | tar -xf - -C "$tmp"
else
  echo "this installer needs tar with --zstd support or the zstd command." >&2
  exit 1
fi
binary="$tmp/apatracode-$version-linux-x86_64/apatra"
if [ ! -f "$binary" ]; then
  echo "archive did not contain apatra." >&2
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
echo "Installed apatra $version to $install_dir/apatra"
