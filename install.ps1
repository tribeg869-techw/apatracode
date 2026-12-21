# Builds and installs the Apatracode terminal UI (apatra) from source on Windows.
# Usage: powershell -ExecutionPolicy Bypass -File install.ps1 [-Version main] [-InstallDir <path>]
#   or: irm https://raw.githubusercontent.com/tribeg869-techw/apatracode/main/install.ps1 | iex
param(
    [string]$Version = $env:APATRACODE_VERSION,
    [string]$InstallDir = $env:APATRACODE_INSTALL_DIR
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$repo = "tribeg869-techw/apatracode"
if (-not $Version) { $Version = "main" }

function Get-SourceFile([string]$Url, [string]$Path) {
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        Invoke-WebRequest -Uri $Url -OutFile $Path -UseBasicParsing
    }
    else {
        Invoke-WebRequest -Uri $Url -OutFile $Path
    }
}

$cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
if (-not $cargo) { throw "cargo was not found. Install Rust from https://rustup.rs, then rerun install.ps1." }

if ($Version -eq "main") {
    $url = "https://github.com/$repo/archive/refs/heads/main.zip"
}
else {
    $url = "https://github.com/$repo/archive/refs/tags/$Version.zip"
}
if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\Apatracode" }

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("apatracode-build-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    $archive = Join-Path $tmp "source.zip"
    Get-SourceFile $url $archive
    $extract = Join-Path $tmp "src"
    Expand-Archive -LiteralPath $archive -DestinationPath $extract -Force
    $project = Get-ChildItem -LiteralPath $extract -Directory | Select-Object -First 1
    if (-not $project -or -not (Test-Path (Join-Path $project.FullName "Cargo.toml"))) {
        throw "source archive did not contain the workspace"
    }

    Write-Host "Building apatra from $Version..."
    Push-Location $project.FullName
    try {
        & $cargo.Source build --release --locked -p apatracode-cli
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }

    $exe = Join-Path $project.FullName "target\release\apatra.exe"
    if (-not (Test-Path $exe)) { throw "build did not produce target\release\apatra.exe" }
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item $exe (Join-Path $InstallDir "apatra.exe") -Force
    foreach ($file in @("README.md", "LICENSE")) {
        $source = Join-Path $project.FullName $file
        if (Test-Path $source) { Copy-Item $source $InstallDir -Force }
    }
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
Write-Host "Installed apatra from $Version to $(Join-Path $InstallDir 'apatra.exe')"
