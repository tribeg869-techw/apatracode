param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$BinDir = "target\release",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not [System.IO.Path]::IsPathRooted($BinDir)) { $BinDir = Join-Path $repo $BinDir }
if (-not [System.IO.Path]::IsPathRooted($OutDir)) { $OutDir = Join-Path $repo $OutDir }

$exe = Join-Path $BinDir "apatra-desktop.exe"
if (-not (Test-Path $exe)) { throw "missing binary: $exe" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$stage = Join-Path ([System.IO.Path]::GetTempPath()) "apatracode-desktop-$Version-windows-x86_64"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item $exe (Join-Path $stage "apatra-desktop.exe")
Copy-Item (Join-Path $repo "README.md") $stage
Copy-Item (Join-Path $repo "LICENSE") $stage

$zip = Join-Path $OutDir "apatracode-desktop-$Version-windows-x86_64.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip

$nsi = Join-Path $PSScriptRoot "installer-desktop.nsi"
$setup = Join-Path $OutDir "apatracode-desktop-$Version-windows-x86_64-setup.exe"
if (Test-Path $setup) { Remove-Item -Force $setup }

$makensis = $null
$command = Get-Command makensis.exe -ErrorAction SilentlyContinue
if ($command) { $makensis = $command.Source }
if (-not $makensis) {
    $candidates = @(
        "${env:ProgramFiles(x86)}\NSIS\makensis.exe",
        "$env:ProgramFiles\NSIS\makensis.exe",
        "$env:ChocolateyInstall\bin\makensis.exe"
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) { $makensis = $candidate; break }
    }
}
if (-not $makensis) { throw "makensis not found; install NSIS (choco install nsis)" }

Push-Location $repo
try {
    & $makensis "/DVERSION=$Version" "/DOUTFILE=$setup" "/DBINDIR=$BinDir" "/DREPO=$repo" $nsi
    if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE" }
}
finally {
    Pop-Location
}

Write-Host "Built $zip and $setup"
