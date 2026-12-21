## Apatracode release

v0.2 releases ship the terminal UI (`apatra`) and the desktop app (`apatra-desktop`); v0.1.0 shipped
the terminal UI only.

| Platform | Files |
|---|---|
| Windows x86_64 | `apatracode-<version>-windows-x86_64-setup.exe` (per-user NSIS installer), `apatracode-<version>-windows-x86_64.zip` (portable `apatra.exe` + README + LICENSE) |
| Linux x86_64 | `apatracode_<version>_amd64.deb`, `apatracode-<version>-x86_64.AppImage`, `apatracode-<version>-linux-x86_64.tar.zst` |
| Checksums | `SHA256SUMS` |
| Installers (terminal UI) | `install.sh` (Linux quick install), `install.ps1` (Windows PowerShell quick install) |

Desktop app (`apatra-desktop`, v0.2+):

| Platform | Files |
|---|---|
| Windows x86_64 | `apatracode-desktop-<version>-windows-x86_64-setup.exe` (per-user NSIS installer, Start Menu shortcut), `apatracode-desktop-<version>-windows-x86_64.zip` (portable `apatra-desktop.exe` + README + LICENSE) |
| Linux x86_64 | `apatracode-desktop_<version>_amd64.deb` (`/usr/bin/apatra-desktop` + desktop entry + icon), `apatracode-desktop-<version>-x86_64.AppImage`, `apatracode-desktop-<version>-linux-x86_64.tar.zst` |

**Quick install:**

```sh
# Linux x86_64
curl -fsSL https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.sh | sh
```

```powershell
# Windows x86_64 (PowerShell)
irm https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.ps1 | iex
```

Both scripts download the release asset, verify it against `SHA256SUMS`, install `apatra`, and
check `apatra --version`. `install.sh` installs to `~/.local/bin` (or `/usr/local/bin` as root);
`install.ps1` installs to `%LOCALAPPDATA%\Programs\Apatracode` and adds it to the user PATH. They
install the terminal UI only; the desktop app is available as the artifacts listed above.

**Unsigned builds:** no artifact is code-signed yet. On Windows, SmartScreen may show
"Windows protected your PC" — choose **More info → Run anyway**. On Linux verify the
checksums with `sha256sum -c SHA256SUMS` before installing.
