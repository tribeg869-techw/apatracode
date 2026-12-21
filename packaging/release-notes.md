## Apatracode Desktop release

Releases ship the desktop app (`apatra-desktop`). The terminal UI (`apatra`) is built from source
(`cargo build --release -p apatracode-cli`).

| Platform | Files |
|---|---|
| Windows x86_64 | `apatracode-desktop-<version>-windows-x86_64-setup.exe` (per-user NSIS installer, Start Menu shortcut), `apatracode-desktop-<version>-windows-x86_64.zip` (portable `apatra-desktop.exe` + README + LICENSE) |
| Linux x86_64 | `apatracode-desktop_<version>_amd64.deb` (`/usr/bin/apatra-desktop` + desktop entry + icon), `apatracode-desktop-<version>-x86_64.AppImage`, `apatracode-desktop-<version>-linux-x86_64.tar.zst` |
| Checksums | `SHA256SUMS` |

**Unsigned builds:** no artifact is code-signed yet. On Windows, SmartScreen may show
"Windows protected your PC" — choose **More info → Run anyway**. On Linux verify the
checksums with `sha256sum -c SHA256SUMS` before installing.
