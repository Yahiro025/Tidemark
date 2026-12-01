# quota-parity.ps1 - Go vs Rust parity for the P10 quota foundation.
#
# FixtureMode (default):
#   * Rust `--print --replay-fixture` must equal the saved Go `--print` bytes and
#     exit code.
#   * Rust `--quota-service --replay-fixture` must reproduce the saved Go ready,
#     snapshot and bye lines byte for byte, filter a hidden subset exactly, and
#     send `readings: []` when every agent is hidden.
#   * Both binaries run one deterministic all-hidden session; their full stdout
#     must match byte for byte.
#
# LiveMode (-LiveMode):
#   * Both binaries read every agent live. Agent ids, order, state and the
#     percentage rounded to whole numbers must match; detail text is compared
#     after digits are replaced, because counts and clock times move between
#     two reads.
#
# Any single field drift exits 1.

[CmdletBinding()]
param(
    [switch]$LiveMode,
    [string]$ReplayFixture = "",
    [string]$FixtureDir = "",
    [string]$RustBin = "",
    [string]$GoBin = ""
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $FixtureDir) {
    $FixtureDir = Join-Path $root 'crates/bloom-quota/tests/fixtures/parity'
}
if (-not $ReplayFixture) {
    $ReplayFixture = Join-Path $FixtureDir 'replay.json'
}
if (-not $RustBin) {
    if ($env:BLOOM_QUOTA_BIN) {
        $RustBin = $env:BLOOM_QUOTA_BIN
    } else {
        $release = Join-Path $root 'crates/bloom-quota/target/release/agentquota.exe'
        $debug = Join-Path $root 'crates/bloom-quota/target/debug/agentquota.exe'
        if (Test-Path $release) { $RustBin = $release } else { $RustBin = $debug }
    }
}
if (-not $GoBin) {
    if ($env:BLOOM_GO_BIN) {
        $GoBin = $env:BLOOM_GO_BIN
    } else {
        $GoBin = Join-Path $env:TEMP 'p10-go/agentquota.exe'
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
    Fail "${label}: first difference at byte $at`n  rust: $lSnip`n  go:   $rSnip"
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
    Fail "Rust binary not found: $RustBin (run cargo build in crates/bloom-quota)"
    exit 1
}
if ($LiveMode -and -not (Test-Path $GoBin)) {
    Fail "Go binary not found: $GoBin (run: go build -o `"$GoBin`" .)"
    exit 1
}

$temp = Join-Path $env:TEMP ('quota-parity-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $temp | Out-Null

try {
    if (-not $LiveMode) {
        # 1. --print, byte for byte.
        $rustPrint = Join-Path $temp 'rust-print.txt'
        $rustCode = Run-ToFile $RustBin ('--print --replay-fixture "' + $ReplayFixture + '"') $rustPrint
        $fixture = Get-Content -Raw -Encoding UTF8 $ReplayFixture | ConvertFrom-Json
        $wantCode = if ($null -ne $fixture.printExitCode) { [int]$fixture.printExitCode } else { 0 }
        Compare-PrintRows $rustPrint (Join-Path $FixtureDir 'go-print.txt') '--print replay'
        Compare-Bytes $rustPrint (Join-Path $FixtureDir 'go-print.txt') '--print replay output'
        Assert ($rustCode -eq $wantCode) "--print exit code $rustCode (want $wantCode)"

        # 2. --quota-service replay against the saved Go transcript lines.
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

        # 3. One deterministic all-hidden session, against the saved Go output.
        $session = Join-Path $FixtureDir 'hidden-session.jsonl'
        $rustHidden = Join-Path $temp 'rust-hidden.jsonl'
        $null = Run-ToFile $RustBin '--quota-service' $rustHidden $session
        Compare-Bytes $rustHidden (Join-Path $FixtureDir 'go-hidden.jsonl') 'deterministic all-hidden session'
    } else {
        # LiveMode: two live reads, compared per field with volatile parts normalized.
        $rustPrint = Join-Path $temp 'rust-live.txt'
        $goPrint = Join-Path $temp 'go-live.txt'
        $null = Run-ToFile $RustBin '--print' $rustPrint
        $null = Run-ToFile $GoBin '--print' $goPrint
        $rustRows = @(Read-PrintRows $rustPrint)
        $goRows = @(Read-PrintRows $goPrint)
        Assert ($rustRows.Count -eq $goRows.Count) "live row count $($rustRows.Count) vs $($goRows.Count)"
        $count = [Math]::Min($rustRows.Count, $goRows.Count)
        for ($i = 0; $i -lt $count; $i++) {
            $r = $rustRows[$i]
            $g = $goRows[$i]
            $label = "row $i ($($g.id))"
            Assert ($r.id -eq $g.id) "$label id"
            Assert ($r.percent -eq $g.percent) "$label percent $($r.percent) vs $($g.percent)"
            Assert ((Normalize-Detail $r.detail) -eq (Normalize-Detail $g.detail)) "$label normalized detail"
        }
    }
} finally {
    Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
}

if ($script:failures -gt 0) {
    Write-Host "$($script:failures) failure(s), $($script:checks) passed check(s)." -ForegroundColor Red
    exit 1
}
Write-Host "parity clean: $($script:checks) check(s)." -ForegroundColor Green
exit 0
