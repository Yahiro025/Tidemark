<#
.SYNOPSIS
    Five-run cold startup probe for the native Tidemark notch (P7).

.DESCRIPTION
    Launches a release build of tidemark.exe N times with --bench and an
    isolated --settings-path, parses the startup marks the binary prints, and
    samples the process footprint while the first frame is on screen.

    Gates (plan section 4.9):
      first_render_ms  p50 <= 1000 ms, p95 <= 1300 ms   (visible pixels)
      data_complete_ms p50 <= 1000 ms, p95 <= 1300 ms   (non-placeholder quota)
      Private Working Set <= 40 MB
      Private Commit      <= 120 MB
      msedgewebview2.exe children of the native PID == 0

    Every run uses a temporary settings file, so the live
    %APPDATA%\com.sehaz.tidemark\settings.json is never read or written. The
    spawned process is always waited for and, on timeout, stopped in finally.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\probe-startup.ps1 -Runs 5

.NOTES
    Output is plain text so it can be captured with `| Tee-Object`.
#>
param(
    [string]$Exe = (Join-Path $PSScriptRoot '..\target\release\tidemark.exe'),
    [string]$Fixture = (Join-Path $PSScriptRoot '..\tests\fixtures\quota\all_11.json'),
    [int]$Runs = 5
)

$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
$Fixture = (Resolve-Path $Fixture).Path
$tempRoot = Join-Path $env:TEMP 'tidemark-p7'
New-Item -ItemType Directory -Force $tempRoot | Out-Null

# A probe must never claim or signal the desktop `TidemarkSingleInstance` mutex,
# so every launch below uses a private name built from this shell's PID.
$previousInstanceName = $env:TIDEMARK_SINGLE_INSTANCE_NAME
$env:TIDEMARK_SINGLE_INSTANCE_NAME = 'TidemarkProbe-' + $PID

function Get-Percentile {
    param([double[]]$Values, [double]$Percent)
    $sorted = @($Values | Sort-Object)
    $rank = [math]::Ceiling(($Percent / 100.0) * $sorted.Count)
    if ($rank -lt 1) { $rank = 1 }
    return [double]$sorted[$rank - 1]
}

function Get-ProcessFootprint {
    param([int]$ProcessId)
    $raw = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$ProcessId" -ErrorAction SilentlyContinue
    if (-not $raw) { return $null }
    [pscustomobject]@{
        PrivateWsMb     = [math]::Round($raw.WorkingSetPrivate / 1MB, 2)
        PrivateCommitMb = [math]::Round($raw.PrivateBytes / 1MB, 2)
        Handles         = [int]$raw.HandleCount
        Threads         = [int]$raw.ThreadCount
    }
}

function Get-WebView2Count {
    param([int]$ProcessId)
    @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$ProcessId" -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ieq 'msedgewebview2.exe' }).Count
}

function Get-QuotaHelperCount {
    param([int]$ProcessId)
    # Shape 1 polls in process, so a child tidemark-quota.exe is a regression.
    @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$ProcessId" -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ieq 'tidemark-quota.exe' }).Count
}

function Get-Mark {
    param([string]$Text, [string]$Name)
    $match = [regex]::Match($Text, "(?m)^$Name=([0-9.]+)\s*$")
    if ($match.Success) { return [double]$match.Groups[1].Value }
    return $null
}

$rows = New-Object System.Collections.Generic.List[object]
$failures = New-Object System.Collections.Generic.List[string]

try {
for ($run = 1; $run -le $Runs; $run++) {
    $settings = Join-Path $tempRoot "settings-probe-$run.json"
    Remove-Item $settings -Force -ErrorAction SilentlyContinue
    $stdout = Join-Path $tempRoot "startup-$run.txt"
    Remove-Item $stdout -Force -ErrorAction SilentlyContinue

    $process = $null
    try {
        $arguments = @('--bench', '--settings-path', $settings, '--quota-fixture', $Fixture)
        $process = Start-Process -FilePath $Exe -ArgumentList $arguments -RedirectStandardOutput $stdout -PassThru

        # Wait until the quota value is painted, then let the window settle for
        # 300 ms before sampling, so the reading is the steady first frame.
        $deadline = (Get-Date).AddSeconds(15)
        $dataComplete = $false
        while ((Get-Date) -lt $deadline) {
            if (Test-Path $stdout) {
                $partial = Get-Content $stdout -Raw -ErrorAction SilentlyContinue
                if ($partial -match 'data_complete_ms=') { $dataComplete = $true; break }
            }
            if ($process.HasExited) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($dataComplete) { Start-Sleep -Milliseconds 300 }

        $footprint = $null
        $webview = 0
        $quotaHelpers = 0
        $alive = $false
        if (-not $process.HasExited) {
            $footprint = Get-ProcessFootprint -ProcessId $process.Id
            $webview = Get-WebView2Count -ProcessId $process.Id
            $quotaHelpers = Get-QuotaHelperCount -ProcessId $process.Id
            $alive = $true
        }

        $null = $process.WaitForExit(15000)
        if (-not $process.HasExited) {
            $process.Kill()
            $null = $process.WaitForExit(5000)
            $failures.Add("run ${run}: process did not exit after --bench")
            $alive = $false
        }

        $text = if (Test-Path $stdout) { Get-Content $stdout -Raw } else { '' }
        $row = [pscustomobject]@{
            Run             = $run
            MainStartMs     = Get-Mark $text 'main_start_ms'
            AppNewMs        = Get-Mark $text 'app_new_ms'
            WindowOpenMs    = Get-Mark $text 'window_open_ms'
            FirstRenderMs   = Get-Mark $text 'first_render_ms'
            DataCompleteMs  = Get-Mark $text 'data_complete_ms'
            PrivateWsMb     = if ($footprint) { $footprint.PrivateWsMb } else { $null }
            PrivateCommitMb = if ($footprint) { $footprint.PrivateCommitMb } else { $null }
            Handles         = if ($footprint) { $footprint.Handles } else { $null }
            Threads         = if ($footprint) { $footprint.Threads } else { $null }
            WebView2        = $webview
            QuotaHelpers    = $quotaHelpers
            AliveAtSample   = $alive
        }
        $rows.Add($row)
    }
    finally {
        if ($process -and -not $process.HasExited) {
            $process.Kill()
            $null = $process.WaitForExit(5000)
        }
    }
}
}
finally {
    # Put the caller's environment back, whatever the run did.
    if ($null -ne $previousInstanceName) {
        $env:TIDEMARK_SINGLE_INSTANCE_NAME = $previousInstanceName
    }
    else {
        Remove-Item Env:TIDEMARK_SINGLE_INSTANCE_NAME -ErrorAction SilentlyContinue
    }
}

Write-Output '=== tidemark cold startup probe (P7) ==='
Write-Output ("exe={0}" -f $Exe)
Write-Output ("fixture={0}" -f $Fixture)
Write-Output ''
$rows | Format-Table Run, MainStartMs, AppNewMs, WindowOpenMs, FirstRenderMs, DataCompleteMs,
    PrivateWsMb, PrivateCommitMb, Handles, Threads, WebView2, QuotaHelpers, AliveAtSample -AutoSize | Out-String -Width 200 | Write-Output

$firstRender = @($rows | Where-Object { $null -ne $_.FirstRenderMs } | ForEach-Object { $_.FirstRenderMs })
$dataComplete = @($rows | Where-Object { $null -ne $_.DataCompleteMs } | ForEach-Object { $_.DataCompleteMs })
$ws = @($rows | Where-Object { $null -ne $_.PrivateWsMb } | ForEach-Object { $_.PrivateWsMb })
$commit = @($rows | Where-Object { $null -ne $_.PrivateCommitMb } | ForEach-Object { $_.PrivateCommitMb })

foreach ($name in @('FirstRenderMs', 'DataCompleteMs')) {
    $values = if ($name -eq 'FirstRenderMs') { $firstRender } else { $dataComplete }
    if ($values.Count -lt $Runs) { $failures.Add("$name missing from $($Runs - $values.Count) run(s)") }
}

if ($firstRender.Count -gt 0) {
    $p50 = Get-Percentile -Values $firstRender -Percent 50
    $p95 = Get-Percentile -Values $firstRender -Percent 95
    Write-Output ("first_render_ms p50={0} p95={1} (gate p50<=1000 p95<=1300)" -f $p50, $p95)
    if ($p50 -gt 1000) { $failures.Add("first_render p50 $p50 ms > 1000 ms") }
    if ($p95 -gt 1300) { $failures.Add("first_render p95 $p95 ms > 1300 ms") }
}
if ($dataComplete.Count -gt 0) {
    $p50 = Get-Percentile -Values $dataComplete -Percent 50
    $p95 = Get-Percentile -Values $dataComplete -Percent 95
    Write-Output ("data_complete_ms p50={0} p95={1} (gate p50<=1000 p95<=1300)" -f $p50, $p95)
    if ($p50 -gt 1000) { $failures.Add("data_complete p50 $p50 ms > 1000 ms") }
    if ($p95 -gt 1300) { $failures.Add("data_complete p95 $p95 ms > 1300 ms") }
}
if ($ws.Count -gt 0) {
    $peak = ($ws | Measure-Object -Maximum).Maximum
    Write-Output ("private_ws_mb max={0} (gate <=40)" -f $peak)
    if ($peak -gt 40) { $failures.Add("Private WS $peak MB > 40 MB") }
}
if ($commit.Count -gt 0) {
    $peak = ($commit | Measure-Object -Maximum).Maximum
    Write-Output ("private_commit_mb max={0} (gate <=120)" -f $peak)
    if ($peak -gt 120) { $failures.Add("Private Commit $peak MB > 120 MB") }
}
$webviews = ($rows | ForEach-Object { $_.WebView2 })
if (@($webviews | Where-Object { $_ -ne 0 }).Count -gt 0) {
    $failures.Add("msedgewebview2.exe children present")
}
Write-Output ("webview2_children max={0} (gate ==0)" -f (($webviews | Measure-Object -Maximum).Maximum))

$helpers = ($rows | ForEach-Object { $_.QuotaHelpers })
if (@($helpers | Where-Object { $_ -ne 0 }).Count -gt 0) {
    $failures.Add("tidemark-quota.exe child quota helper present")
}
Write-Output ("quota_helper_children max={0} (gate ==0)" -f (($helpers | Measure-Object -Maximum).Maximum))

$stray = @(Get-Process tidemark -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe })
Write-Output ("stray_processes={0} (gate ==0)" -f $stray.Count)
if ($stray.Count -gt 0) { $failures.Add("$($stray.Count) tidemark process(es) left running") }
Write-Output ''
if ($failures.Count -eq 0) {
    Write-Output 'RESULT: PASS'
    exit 0
}
Write-Output 'RESULT: FAIL'
$failures | ForEach-Object { Write-Output ("  - {0}" -f $_) }
exit 1
