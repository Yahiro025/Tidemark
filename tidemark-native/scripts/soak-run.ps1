<#
.SYNOPSIS
    Idle soak recorder for the native Tidemark notch (P7).

.DESCRIPTION
    Launches tidemark.exe with an isolated settings file, warms up for five
    seconds, then samples the idle process on a fixed interval. Each sample is
    one JSONL line matching the SoakSample struct in
    tidemark-native/tests/p7_hardening.rs, so validate_soak / the P7 test can
    reject a truncated, interrupted, or leaking run.

    Fields per line:
      ts_unix_s, elapsed_s, private_ws_mb, private_commit_mb,
      handles, threads, cpu_pct, webview2_count, alive

    cpu_pct is the CPU delta over the wall delta, as a percentage of one core.
    webview2_count counts msedgewebview2.exe children of the spawned PID.

    The default is the full 12-hour desk soak (720 minutes, 60 s interval).
    A short run is for smoke-checking the harness only; it does not replace the
    12-hour evidence the plan requires.

    The spawned test process is stopped in finally, so no stray process is
    ever left behind.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\soak-run.ps1 -DurationMinutes 3 -IntervalSeconds 10 -OutFile .\soak.jsonl

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\soak-run.ps1
#>
param(
    [string]$Exe = (Join-Path $PSScriptRoot '..\target\release\tidemark.exe'),
    [double]$DurationMinutes = 720,
    [int]$IntervalSeconds = 60,
    [string]$OutFile = (Join-Path $env:TEMP 'tidemark-p7\soak.jsonl'),
    [string]$Fixture = ''
)

$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
if ($Fixture -ne '') { $Fixture = (Resolve-Path $Fixture).Path }

$tempRoot = Join-Path $env:TEMP 'tidemark-p7'
New-Item -ItemType Directory -Force $tempRoot | Out-Null
$outDir = Split-Path -Parent $OutFile
if ($outDir -ne '') { New-Item -ItemType Directory -Force $outDir | Out-Null }
Remove-Item $OutFile -Force -ErrorAction SilentlyContinue

$settings = Join-Path $tempRoot ("settings-soak-{0}.json" -f [guid]::NewGuid().ToString('N'))

function Get-ProcessFootprint {
    param([int]$ProcessId, [System.Diagnostics.Process]$Process)
    # A single WMI read can return a near-zero WorkingSetPrivate while the
    # counter refreshes, which would look like a 28 MB drop. The same read also
    # fails outright for a moment when the perf provider is busy, and a 12-hour
    # soak would lose the whole run to one such gap. Retry an implausible or
    # missing reading for up to two seconds instead of recording it.
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        $raw = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$ProcessId" -ErrorAction SilentlyContinue
        if ($raw) {
            $ws = [math]::Round($raw.WorkingSetPrivate / 1MB, 2)
            $commit = [math]::Round($raw.PrivateBytes / 1MB, 2)
            if ($ws -ge 1.0 -and $commit -ge 1.0) {
                $Process.Refresh()
                return [pscustomobject]@{
                    PrivateWsMb     = $ws
                    PrivateCommitMb = $commit
                    Handles         = [int]$raw.HandleCount
                    Threads         = [int]$raw.ThreadCount
                }
            }
        }
        Start-Sleep -Milliseconds 250
        if ($Process.HasExited) { break }
    }
    return $null
}

function Get-WebView2Count {
    param([int]$ProcessId)
    @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$ProcessId" -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
}

$arguments = @('--settings-path', $settings)
if ($Fixture -ne '') { $arguments += @('--quota-fixture', $Fixture) }

$samples = New-Object System.Collections.Generic.List[object]
$clock = [System.Diagnostics.Stopwatch]::StartNew()
$process = $null
$diedEarly = $false
# Private mutex name: the soak must never claim or reveal the desktop instance.
$previousInstanceName = $env:TIDEMARK_SINGLE_INSTANCE_NAME
$env:TIDEMARK_SINGLE_INSTANCE_NAME = 'TidemarkProbe-' + $PID

try {
    $process = Start-Process -FilePath $Exe -ArgumentList $arguments -PassThru
    Start-Sleep -Seconds 5

    $cpuPreviousMs = 0.0
    $wallPreviousMs = 0.0
    try {
        $process.Refresh()
        $cpuPreviousMs = $process.TotalProcessorTime.TotalMilliseconds
    }
    catch {
        $cpuPreviousMs = 0.0
    }
    $wallPreviousMs = $clock.Elapsed.TotalMilliseconds

    while ($clock.Elapsed.TotalMinutes -lt $DurationMinutes) {
        $alive = -not $process.HasExited
        if (-not $alive) {
            $diedEarly = $true
        }

        $footprint = if ($alive) { Get-ProcessFootprint -ProcessId $process.Id -Process $process } else { $null }
        if ($alive -and -not $footprint) {
            throw "could not read process counters at $([math]::Round($clock.Elapsed.TotalSeconds, 1)) s"
        }
        $webview = if ($alive) { Get-WebView2Count -ProcessId $process.Id } else { 0 }

        $cpuNowMs = $cpuPreviousMs
        try {
            $process.Refresh()
            $cpuNowMs = $process.TotalProcessorTime.TotalMilliseconds
        }
        catch {
            $cpuNowMs = $cpuPreviousMs
        }
        $wallNowMs = $clock.Elapsed.TotalMilliseconds
        $deltaWall = $wallNowMs - $wallPreviousMs
        $cpuPct = if ($deltaWall -gt 0) { [math]::Round(100.0 * ($cpuNowMs - $cpuPreviousMs) / $deltaWall, 3) } else { 0.0 }
        $cpuPreviousMs = $cpuNowMs
        $wallPreviousMs = $wallNowMs

        $sample = [ordered]@{
            ts_unix_s        = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
            elapsed_s        = [math]::Round($clock.Elapsed.TotalSeconds, 1)
            private_ws_mb    = if ($footprint) { $footprint.PrivateWsMb } else { 0.0 }
            private_commit_mb = if ($footprint) { $footprint.PrivateCommitMb } else { 0.0 }
            handles          = if ($footprint) { $footprint.Handles } else { 0 }
            threads          = if ($footprint) { $footprint.Threads } else { 0 }
            cpu_pct          = $cpuPct
            webview2_count   = $webview
            alive            = $alive
        }
        $samples.Add([pscustomobject]$sample)
        # AppendAllText with UTF8Encoding($false) keeps the JSONL BOM-free; PS
        # 5.1's `-Encoding UTF8` would put a BOM in front of the first sample
        # and break strict JSON parsing.
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::AppendAllText($OutFile, (($sample | ConvertTo-Json -Compress) + [Environment]::NewLine), $utf8NoBom)

        if (-not $alive) { break }
        Start-Sleep -Seconds $IntervalSeconds
    }
}
finally {
    if ($process -and -not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        $null = $process.WaitForExit(5000)
    }
    if ($null -ne $previousInstanceName) {
        $env:TIDEMARK_SINGLE_INSTANCE_NAME = $previousInstanceName
    }
    else {
        Remove-Item Env:TIDEMARK_SINGLE_INSTANCE_NAME -ErrorAction SilentlyContinue
    }
}

$wsValues = @($samples | Where-Object { $_.alive } | ForEach-Object { $_.private_ws_mb })
$commitValues = @($samples | Where-Object { $_.alive } | ForEach-Object { $_.private_commit_mb })
$handleValues = @($samples | Where-Object { $_.alive } | ForEach-Object { $_.handles })
$cpuValues = @($samples | ForEach-Object { $_.cpu_pct })
$webviewPeak = if ($samples.Count -gt 0) { ($samples | ForEach-Object { $_.webview2_count } | Measure-Object -Maximum).Maximum } else { 0 }

Write-Output '=== tidemark idle soak (P7) ==='
Write-Output ("exe={0}" -f $Exe)
Write-Output ("fixture={0}" -f $(if ($Fixture -ne '') { $Fixture } else { '(none)' }))
Write-Output ("out={0}" -f (Resolve-Path $OutFile).Path)
Write-Output ("duration_minutes_requested={0} interval_s={1} samples={2}" -f $DurationMinutes, $IntervalSeconds, $samples.Count)
if ($samples.Count -gt 0) {
    $first = $samples[0]
    $last = $samples[$samples.Count - 1]
    Write-Output ("elapsed_s_first={0} elapsed_s_last={1}" -f $first.elapsed_s, $last.elapsed_s)
    Write-Output ("private_ws_mb first={0} last={1} min={2} max={3} drift={4}" -f $first.private_ws_mb, $last.private_ws_mb,
        ($wsValues | Measure-Object -Minimum).Minimum, ($wsValues | Measure-Object -Maximum).Maximum,
        [math]::Round($last.private_ws_mb - $first.private_ws_mb, 2))
    Write-Output ("private_commit_mb first={0} last={1} max={2}" -f $first.private_commit_mb, $last.private_commit_mb,
        ($commitValues | Measure-Object -Maximum).Maximum)
    Write-Output ("handles first={0} last={1} drift={2}" -f $first.handles, $last.handles, ($last.handles - $first.handles))
    Write-Output ("threads first={0} last={1}" -f $first.threads, $last.threads)
    Write-Output ("cpu_pct avg={0} max={1}" -f [math]::Round((($cpuValues | Measure-Object -Average).Average), 3),
        ($cpuValues | Measure-Object -Maximum).Maximum)
    Write-Output ("webview2_children max={0}" -f $webviewPeak)
}

$stray = @(Get-Process tidemark -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe })
Write-Output ("stray_processes={0}" -f $stray.Count)
Write-Output ''

if ($diedEarly) {
    Write-Output 'RESULT: FAIL (process exited before the soak finished)'
    exit 1
}
if ($samples.Count -eq 0) {
    Write-Output 'RESULT: FAIL (no samples)'
    exit 1
}
if ($stray.Count -gt 0) {
    Write-Output 'RESULT: FAIL (stray process left behind)'
    exit 1
}
Write-Output 'RESULT: PASS (samples written; validate with the P7 soak parser)'
exit 0
