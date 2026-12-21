## Apatracode release

v0.1 releases ship the terminal UI (`apatra`). The desktop app (`apatra-desktop`) follows in v0.2.

| Platform | Files |
|---|---|
| Windows x86_64 | `apatracode-<version>-windows-x86_64-setup.exe` (per-user NSIS installer), `apatracode-<version>-windows-x86_64.zip` (portable `apatra.exe` + README + LICENSE) |
| Linux x86_64 | `apatracode_<version>_amd64.deb`, `apatracode-<version>-x86_64.AppImage`, `apatracode-<version>-linux-x86_64.tar.zst` |
| Checksums | `SHA256SUMS` |

**Unsigned builds:** no artifact is code-signed yet. On Windows, SmartScreen may show
"Windows protected your PC" — choose **More info → Run anyway**. On Linux verify the
checksums with `sha256sum -c SHA256SUMS` before installing.
