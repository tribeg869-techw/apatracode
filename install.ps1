# Installs the Apatracode terminal UI (apatra) on Windows x86_64 from GitHub releases.
# Usage: powershell -ExecutionPolicy Bypass -File install.ps1 [-Version v0.1.0] [-InstallDir <path>]
#   or: irm https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.ps1 | iex
param(
    [string]$Version = $env:APATRACODE_VERSION,
    [string]$InstallDir = $env:APATRACODE_INSTALL_DIR
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
function Get-ReleaseFile([string]$Url, [string]$Path) {
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        Invoke-WebRequest -Uri $Url -OutFile $Path -UseBasicParsing
    }
    else {
        Invoke-WebRequest -Uri $Url -OutFile $Path
    }
}

$repo = "tribeg869-techw/apatracode"

if (-not $Version) {
    $latest = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers @{ "User-Agent" = "apatracode-installer" }
    $Version = $latest.tag_name
}
if (-not $Version) { throw "could not determine the latest release; pass -Version v0.1.0" }
$tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }
$ver = $tag.Substring(1)
if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\Apatracode" }

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("apatracode-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    $base = "https://github.com/$repo/releases/download/$tag"
    $asset = "apatracode-$ver-windows-x86_64.zip"
    $zip = Join-Path $tmp $asset
    $sums = Join-Path $tmp "SHA256SUMS"
    Get-ReleaseFile "$base/$asset" $zip
    Get-ReleaseFile "$base/SHA256SUMS" $sums
    $expected = $null
    foreach ($line in Get-Content $sums) {
        $parts = $line -split '\s+', 2
        if ($parts.Count -eq 2 -and $parts[1].Trim() -eq $asset) {
            $expected = $parts[0].Trim()
            break
        }
    }
    if (-not $expected) { throw "SHA256SUMS has no entry for $asset" }
    $actual = (Get-FileHash -Algorithm SHA256 -Path $zip).Hash
    if ($actual -ne $expected) { throw "checksum mismatch for $asset" }

    $extract = Join-Path $tmp "extract"
    Expand-Archive -LiteralPath $zip -DestinationPath $extract -Force
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item (Join-Path $extract "apatra.exe") (Join-Path $InstallDir "apatra.exe") -Force
    Copy-Item (Join-Path $extract "README.md") $InstallDir -Force
    Copy-Item (Join-Path $extract "LICENSE") $InstallDir -Force
}
finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$entries = @()
if ($userPath) { $entries = @($userPath -split ";" | Where-Object { $_ }) }
$found = $entries | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') }
if (-not $found) {
    $newPath = (@($entries) + $InstallDir) -join ";"
    [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
    $env:Path = "$env:Path;$InstallDir"
    Write-Host "Added $InstallDir to the user PATH; open a new terminal to use apatra."
}

& (Join-Path $InstallDir "apatra.exe") --version
Write-Host "Installed apatra $ver to $(Join-Path $InstallDir 'apatra.exe')"
