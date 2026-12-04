# quota-parity.ps1 - Rust quota binary against the saved golden fixtures.
#
# The fixtures under `crates/tidemark-quota/tests/fixtures/parity/` were captured
# from the last Go helper before P14 deleted it. They are the parity contract
# now: the Rust binary must reproduce those bytes, with no Go toolchain present.
# P9 keeps the archived installer of that Go-helper release for rollback.
#
#   * `--print --replay-fixture` must equal `go-print.txt` bytes and exit code.
#   * `--quota-service --replay-fixture` must reproduce the saved ready, snapshot
#     and bye lines byte for byte, filter a hidden subset exactly, and send
#     `readings: []` when every agent is hidden.
#   * Both binaries run one deterministic all-hidden session; their full stdout
#     must match byte for byte.
#
# Any single field drift exits 1.

[CmdletBinding()]
param(
    [string]$ReplayFixture = "",
    [string]$FixtureDir = "",
    [string]$RustBin = ""
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $FixtureDir) {
    $FixtureDir = Join-Path $root 'crates/tidemark-quota/tests/fixtures/parity'
}
if (-not $ReplayFixture) {
    $ReplayFixture = Join-Path $FixtureDir 'replay.json'
}
if (-not $RustBin) {
    if ($env:TIDEMARK_QUOTA_BIN) {
        $RustBin = $env:TIDEMARK_QUOTA_BIN
    } else {
        $release = Join-Path $root 'crates/tidemark-quota/target/release/tidemark-quota.exe'
        $debug = Join-Path $root 'crates/tidemark-quota/target/debug/tidemark-quota.exe'
        if (Test-Path $release) { $RustBin = $release } else { $RustBin = $debug }
    }
}

$script:failures = 0
$script:checks = 0

function Fail([string]$message) {
    $script:failures++
    Write-Host "FAIL: $message" -ForegroundColor Red
}

function Pass([string]$message) {
    $script:checks++
    Write-Host "ok: $message"
}

function Read-Bytes([string]$path) {
    return [System.IO.File]::ReadAllBytes($path)
}

function Compare-Bytes([string]$leftPath, [string]$rightPath, [string]$label) {
    $left = Read-Bytes $leftPath
    $right = Read-Bytes $rightPath
    $equal = ($left.Length -eq $right.Length)
    if ($equal) {
        for ($i = 0; $i -lt $left.Length; $i++) {
            if ($left[$i] -ne $right[$i]) { $equal = $false; break }
        }
    }
    if ($equal) {
        Pass "$label ($($left.Length) bytes)"
        return
    }
    $limit = [Math]::Min($left.Length, $right.Length)
    $at = -1
    for ($i = 0; $i -lt $limit; $i++) {
        if ($left[$i] -ne $right[$i]) { $at = $i; break }
    }
    if ($at -lt 0) { $at = $limit }
    $l = [System.Text.Encoding]::UTF8.GetString($left)
    $r = [System.Text.Encoding]::UTF8.GetString($right)
    $from = [Math]::Max(0, $at - 60)
    $lSnip = if ($l.Length -gt $from) { $l.Substring($from, [Math]::Min(160, $l.Length - $from)) } else { '' }
    $rSnip = if ($r.Length -gt $from) { $r.Substring($from, [Math]::Min(160, $r.Length - $from)) } else { '' }
    Fail "${label}: first difference at byte $at`n  rust:  $lSnip`n  golden: $rSnip"
}

function Run-ToFile([string]$exe, [string]$arguments, [string]$outPath, [string]$stdinPath = "") {
    if (Test-Path $outPath) { Remove-Item -Force $outPath }
    $redirect = if ($stdinPath) { '< "' + $stdinPath + '" ' } else { '' }
    $line = '"' + $exe + '" ' + $arguments + ' ' + $redirect + '> "' + $outPath + '" 2>nul'
    & cmd.exe /c $line
    return $LASTEXITCODE
}

function Write-Lf([string]$path, [string]$text) {
    $normalized = $text.Replace([string][char]13, '')
    [System.IO.File]::WriteAllText($path, $normalized, (New-Object System.Text.UTF8Encoding($false)))
}

function Normalize-Detail([string]$text) {
    if ($null -eq $text) { return '' }
    return ($text -replace '\d+', '#')
}

function Assert([bool]$condition, [string]$message) {
    if ($condition) { Pass $message } else { Fail $message }
}

function Read-PrintRows([string]$path) {
    $rows = @()
    foreach ($line in [System.IO.File]::ReadAllLines($path, [System.Text.Encoding]::UTF8)) {
        if ($line.Trim().Length -eq 0) { continue }
        if ($line -match '^(\S+)\s+(\S+)\s+(.*)$') {
            $used = $Matches[2]
            $percent = if ($used -eq [string][char]0x2014) { 'none' } else { $used.TrimEnd('%') }
            $rows += [pscustomobject]@{ id = $Matches[1]; percent = $percent; detail = $Matches[3] }
        }
    }
    return $rows
}

function Compare-PrintRows([string]$leftPath, [string]$rightPath, [string]$label) {
    $left = @(Read-PrintRows $leftPath)
    $right = @(Read-PrintRows $rightPath)
    if ($left.Count -ne $right.Count) {
        Fail "${label}: $($left.Count) rows vs $($right.Count)"
        return
    }
    for ($i = 0; $i -lt $left.Count; $i++) {
        $l = $left[$i]
        $r = $right[$i]
        if ($l.id -ne $r.id) { Fail "${label}: row $i id $($l.id) vs $($r.id)" }
        elseif ($l.percent -ne $r.percent) { Fail "${label}: agent $($r.id) percent $($l.percent) vs $($r.percent)" }
        elseif ((Normalize-Detail $l.detail) -ne (Normalize-Detail $r.detail)) { Fail "${label}: agent $($r.id) detail differs" }
    }
}

if (-not (Test-Path $RustBin)) {
    Fail "Rust binary not found: $RustBin (run cargo build in crates/tidemark-quota)"
    exit 1
}

$temp = Join-Path $env:TEMP ('quota-parity-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $temp | Out-Null

try {
    # 1. --print, byte for byte.
    $rustPrint = Join-Path $temp 'rust-print.txt'
    $rustCode = Run-ToFile $RustBin ('--print --replay-fixture "' + $ReplayFixture + '"') $rustPrint
    $fixture = Get-Content -Raw -Encoding UTF8 $ReplayFixture | ConvertFrom-Json
    $wantCode = if ($null -ne $fixture.printExitCode) { [int]$fixture.printExitCode } else { 0 }
    Compare-PrintRows $rustPrint (Join-Path $FixtureDir 'go-print.txt') '--print replay'
    Compare-Bytes $rustPrint (Join-Path $FixtureDir 'go-print.txt') '--print replay output'
    Assert ($rustCode -eq $wantCode) "--print exit code $rustCode (want $wantCode)"

    # 2. --quota-service replay against the saved golden transcript lines.
    $rustService = Join-Path $temp 'rust-service.jsonl'
    $serviceCode = Run-ToFile $RustBin ('--quota-service --replay-fixture "' + $ReplayFixture + '"') $rustService (Join-Path $FixtureDir 'service-session.jsonl')
    Assert ($serviceCode -eq 0) "--quota-service exit code $serviceCode"

    $lines = [System.IO.File]::ReadAllLines($rustService, [System.Text.Encoding]::UTF8)
    Assert ($lines.Count -eq 5) "--quota-service wrote 5 lines (got $($lines.Count))"
    if ($lines.Count -ge 5) {
        $readyPath = Join-Path $temp 'rust-ready.jsonl'
        $snapshotPath = Join-Path $temp 'rust-snapshot.jsonl'
        $byePath = Join-Path $temp 'rust-bye.jsonl'
        Write-Lf $readyPath ($lines[0] + [string][char]10)
        Write-Lf $snapshotPath ($lines[2] + [string][char]10)
        Write-Lf $byePath ($lines[4] + [string][char]10)
        Compare-Bytes $readyPath (Join-Path $FixtureDir 'go-ready.jsonl') 'ready line'
        Compare-Bytes $snapshotPath (Join-Path $FixtureDir 'go-snapshot.jsonl') 'settled snapshot'
        Compare-Bytes $byePath (Join-Path $FixtureDir 'go-bye.jsonl') 'bye line'

        $empty = $lines[1] | ConvertFrom-Json
        Assert ($empty.op -eq 'snapshot' -and $empty.readings.Count -eq 0) 'all-hidden hello sends an empty snapshot array'
        Assert ($lines[1] -match '"readings":\[\]') 'empty snapshot is encoded as readings: []'

        $subset = $lines[3] | ConvertFrom-Json
        $expected = @('kiro', 'codex', 'copilot', 'devin', 'antigravity', 'grokbot', 'commandcode', 'qoder', 'opencode')
        $ids = @($subset.readings | ForEach-Object { $_.id })
        Assert (($ids -join ',') -eq ($expected -join ',')) 'hidden subset removes exactly claude and opendesign, in order'
    }

    # 3. One deterministic all-hidden session, against the saved golden output.
    $session = Join-Path $FixtureDir 'hidden-session.jsonl'
    $rustHidden = Join-Path $temp 'rust-hidden.jsonl'
    $null = Run-ToFile $RustBin '--quota-service' $rustHidden $session
    Compare-Bytes $rustHidden (Join-Path $FixtureDir 'go-hidden.jsonl') 'deterministic all-hidden session'
} finally {
    Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
}

if ($script:failures -gt 0) {
    Write-Host "$($script:failures) failure(s), $($script:checks) passed check(s)." -ForegroundColor Red
    exit 1
}
Write-Host "parity clean: $($script:checks) check(s)." -ForegroundColor Green
exit 0
