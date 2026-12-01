<#
.SYNOPSIS
    Packages a Bloom 4.0 release staging folder for the native app.

.DESCRIPTION
    Produces `dist\bloom-<version>-win64\` containing:

      bloom.exe                 native Rust/GPUI app (bloom-native target)
      agentquota.exe            Rust quota CLI and Claude hook binary
                                (`crates/bloom-quota` target)
      assets\marks\             agent marks plus ATTRIBUTION.md and licenses
      LICENSE
      PRESERVE-ON-UPGRADE.txt   the two user-data paths an upgrade must not touch

    The installer replaces `%LOCALAPPDATA%\com.sehaz.bloom\agentquota.exe` in
    place, so the Claude hook paths already written by `--install-claude-feed`
    and `--install-claude-activity` keep working with no settings rewrite.

    UPGRADE / ROLLBACK CONTRACT (3.11 stays installable):
      An installer or upgrade MUST preserve these paths exactly as found:
        %LOCALAPPDATA%\com.sehaz.bloom\EBWebView      (3.11 WebView2 profile)
        %APPDATA%\com.sehaz.bloom\settings.json       (settings, all keys)
      Deleting either one, or moving it aside "just in case", breaks a rollback
      to the archived 3.11 installer, so this script never writes to, and
      refuses to stage inside, either folder.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\package-release.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\package-release.ps1 -Version 4.0.0 -SkipBuild
#>
param(
    [string]$Version = '',
    [string]$OutDir = (Join-Path $PSScriptRoot '..\..\dist'),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

# Keep the build within the 2-job budget this repository uses everywhere.
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$crateRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

if ($Version -eq '') {
    $cargoToml = Get-Content (Join-Path $crateRoot 'Cargo.toml') -Raw
    $match = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"\s*$')
    if (-not $match.Success) { throw "could not read the crate version from $crateRoot\Cargo.toml" }
    $Version = $match.Groups[1].Value
}

# Refuse to stage anywhere inside the live user-data folders: a packaging run
# must never create, replace, or clear the 3.11 profile or the settings file.
$protected = @(
    (Join-Path $env:LOCALAPPDATA 'com.sehaz.bloom'),
    (Join-Path $env:APPDATA 'com.sehaz.bloom')
)
if (-not $OutDir) { throw 'OutDir resolved to an empty path' }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$staging = Join-Path (Resolve-Path $OutDir).Path "bloom-$Version-win64"
foreach ($folder in $protected) {
    if (-not (Test-Path $folder)) { continue }
    $full = (Resolve-Path $folder).Path
    if ($staging.StartsWith($full, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "refusing to stage inside $full; that folder holds preserved user data"
    }
}

if (Test-Path $staging) {
    Remove-Item $staging -Recurse -Force
}
New-Item -ItemType Directory -Force $staging | Out-Null
New-Item -ItemType Directory -Force (Join-Path $staging 'assets') | Out-Null

$appExe = Join-Path $crateRoot 'target\release\bloom-native.exe'
if (-not $SkipBuild) {
    Write-Output '=== cargo build --release ==='
    Push-Location $crateRoot
    try {
        & cargo build --release --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed ($LASTEXITCODE)" }
    }
    finally {
        Pop-Location
    }
}
if (-not (Test-Path $appExe)) {
    throw "missing $appExe; run without -SkipBuild or build the crate first"
}

# `agentquota.exe` is the Rust quota crate's release build. Nothing about the
# hook side changes: the file name, the install path, and every flag are the
# same ones the Claude status-line and activity hooks already call.
Write-Output '=== cargo build --release (bloom-quota) ==='
$quotaRoot = Join-Path $repoRoot 'crates\bloom-quota'
$helperExe = Join-Path $quotaRoot 'target\release\agentquota.exe'
if (-not $SkipBuild) {
    & cargo build --manifest-path (Join-Path $quotaRoot 'Cargo.toml') --release --locked
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release for crates/bloom-quota failed ($LASTEXITCODE)" }
}
if (-not (Test-Path $helperExe)) {
    throw "missing $helperExe; run without -SkipBuild or build crates/bloom-quota first"
}
Copy-Item $helperExe (Join-Path $staging 'agentquota.exe') -Force

Copy-Item $appExe (Join-Path $staging 'bloom.exe') -Force

$marks = Join-Path $crateRoot 'assets\marks'
Copy-Item $marks (Join-Path $staging 'assets\marks') -Recurse -Force

$license = Join-Path $repoRoot 'bloom\LICENSE'
if (-not (Test-Path $license)) { throw "missing $license" }
Copy-Item $license (Join-Path $staging 'LICENSE') -Force

$attribution = Join-Path $staging 'assets\marks\ATTRIBUTION.md'
if (-not (Test-Path $attribution)) { throw "missing marks attribution at $attribution" }

$notes = @'
Bloom 4.0 upgrade and rollback contract

An installer, upgrade, or repair MUST preserve both paths exactly as found:

  %LOCALAPPDATA%\com.sehaz.bloom\EBWebView    (3.11 WebView2 profile)
  %APPDATA%\com.sehaz.bloom\settings.json     (all settings keys)

4.0 does not read the WebView2 profile; it is kept only so the archived 3.11
installer still starts with the same settings after a rollback. Do not delete,
move, or rewrite either path during upgrade, uninstall of 4.0, or rollback.
'@
Set-Content -Path (Join-Path $staging 'PRESERVE-ON-UPGRADE.txt') -Value $notes -Encoding ASCII

Write-Output ''
Write-Output ("staging={0}" -f $staging)
Get-ChildItem $staging -Recurse -File | ForEach-Object {
    Write-Output ("  {0} ({1:N0} bytes)" -f $_.FullName.Substring($staging.Length + 1), $_.Length)
}
Write-Output ''
Write-Output 'Release staging complete. Preserve EBWebView and settings.json on upgrade.'
