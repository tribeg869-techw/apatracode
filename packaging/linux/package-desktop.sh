#!/usr/bin/env bash
# Builds the Linux release artifacts for the desktop app (apatra-desktop):
#   apatracode-desktop-<version>-linux-x86_64.tar.zst
#   apatracode-desktop_<version>_amd64.deb
#   apatracode-desktop-<version>-x86_64.AppImage
# Usage: packaging/linux/package-desktop.sh <version> <path-to-apatra-desktop> <output-dir>
set -euo pipefail

version="${1:?usage: package-desktop.sh <version> <binary> <output-dir>}"
binary="${2:?usage: package-desktop.sh <version> <binary> <output-dir>}"
out_dir="${3:?usage: package-desktop.sh <version> <binary> <output-dir>}"

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
arch="x86_64"
binary="$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")"
[ -x "$binary" ] || { echo "binary not found or not executable: $binary" >&2; exit 1; }
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Portable tar.zst archive.
stage="$tmp/apatracode-desktop-$version-linux-$arch"
mkdir -p "$stage"
install -m 0755 "$binary" "$stage/apatra-desktop"
install -m 0644 "$repo_root/README.md" "$repo_root/LICENSE" "$stage/"
tar --zstd -cf "$out_dir/apatracode-desktop-$version-linux-$arch.tar.zst" \
  -C "$tmp" "apatracode-desktop-$version-linux-$arch"

# Debian package.
deb="$tmp/deb"
mkdir -p "$deb/DEBIAN" "$deb/usr/bin" "$deb/usr/share/applications" \
  "$deb/usr/share/pixmaps" "$deb/usr/share/doc/apatracode-desktop"
install -m 0755 "$binary" "$deb/usr/bin/apatra-desktop"
install -m 0644 "$repo_root/assets/logo.png" "$deb/usr/share/pixmaps/apatracode.png"
install -m 0644 "$repo_root/README.md" "$deb/usr/share/doc/apatracode-desktop/README.md"
install -m 0644 "$repo_root/LICENSE" "$deb/usr/share/doc/apatracode-desktop/copyright"
cat > "$deb/usr/share/applications/apatracode-desktop.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Apatracode Desktop
Comment=Coding agent desktop app
Exec=apatra-desktop
Icon=apatracode
Terminal=false
Categories=Development;Utility;
EOF
installed_size="$(du -sk "$deb/usr" | cut -f1)"
cat > "$deb/DEBIAN/control" <<EOF
Package: apatracode-desktop
Version: $version
Section: devel
Priority: optional
Architecture: amd64
Depends: libc6 (>= 2.31)
Installed-Size: $installed_size
Maintainer: Apatracode Maintainers <maintainers@apatracode.invalid>
Homepage: https://github.com/tribeg869-techw/apatracode
Description: Coding agent desktop app (apatra-desktop)
 Apatracode desktop client built with egui; pairs with the Apatracode
 engine and the apatra terminal UI.
EOF
dpkg-deb --root-owner-group --build "$deb" "$out_dir/apatracode-desktop_${version}_amd64.deb" >/dev/null

# AppImage (built without FUSE by extracting appimagetool first).
appdir="$tmp/apatracode-desktop.AppDir"
mkdir -p "$appdir/usr/bin"
install -m 0755 "$binary" "$appdir/usr/bin/apatra-desktop"
install -m 0644 "$repo_root/assets/logo.png" "$appdir/apatracode.png"
cat > "$appdir/apatracode-desktop.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Apatracode Desktop
Comment=Coding agent desktop app
Exec=apatra-desktop
Icon=apatracode
Terminal=false
Categories=Development;Utility;
EOF
cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/apatra-desktop" "$@"
EOF
chmod 0755 "$appdir/AppRun"

tool_dir="$tmp/appimagetool"
mkdir -p "$tool_dir"
if [ -n "${APPIMAGETOOL:-}" ] && [ -x "$APPIMAGETOOL" ]; then
  cp "$APPIMAGETOOL" "$tool_dir/appimagetool"
else
  curl -fsSL --retry 3 -o "$tool_dir/appimagetool" \
    "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
fi
chmod 0755 "$tool_dir/appimagetool"
(cd "$tool_dir" && ./appimagetool --appimage-extract >/dev/null)
ARCH=x86_64 "$tool_dir/squashfs-root/AppRun" --no-appstream \
  "$appdir" "$out_dir/apatracode-desktop-$version-$arch.AppImage"

echo "Built desktop Linux artifacts in $out_dir:"
ls -la "$out_dir"
