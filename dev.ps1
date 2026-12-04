# Run from PowerShell with .\dev.ps1.
$ErrorActionPreference = 'Stop'
$native = Join-Path $PSScriptRoot 'tidemark-native'
$target = Join-Path $native 'target'
$runDir = Join-Path $target 'dev-run'
$stagedExe = Join-Path $runDir 'tidemark-dev.exe'
$appData = Join-Path $runDir 'appdata'

$sha = [Security.Cryptography.SHA256]::Create()
try {
    $pathBytes = [Text.Encoding]::UTF8.GetBytes($stagedExe.ToUpperInvariant())
    $tag = [BitConverter]::ToString($sha.ComputeHash($pathBytes)).Replace('-', '')
} finally {
    $sha.Dispose()
}
$instance = "TidemarkDev-$tag"
$lock = [Threading.Mutex]::new($false, "Local\$instance-build")
$locked = $false
$previousJobs = $env:CARGO_BUILD_JOBS

try {
    try {
        $locked = $lock.WaitOne(0)
    } catch [Threading.AbandonedMutexException] {
        $locked = $true
    }
    if (!$locked) { throw 'A Tidemark build is already running for this checkout.' }

    # Use the release profile because GPUI's full debug info exhausted memory.
    $env:CARGO_BUILD_JOBS = '1'
    & cargo build --release --locked --manifest-path (Join-Path $PSScriptRoot 'crates/tidemark-quota/Cargo.toml') --bin tidemark-quota
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & cargo build --release --locked --manifest-path (Join-Path $native 'Cargo.toml') --target-dir $target --bin tidemark
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    # Cargo builds a separate executable so the old preview survives a failed build.
    $newExe = Get-Item -LiteralPath (Join-Path $target 'release\tidemark.exe')
    New-Item -ItemType Directory -Force -Path $appData | Out-Null
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    Get-Process -Name tidemark-dev -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -eq $session -and $_.Path -eq $stagedExe } |
        ForEach-Object {
            Stop-Process -InputObject $_
            if (!$_.WaitForExit(5000)) { throw 'The Tidemark test copy did not stop.' }
        }

    Copy-Item -LiteralPath $newExe.FullName -Destination $stagedExe -Force
    # The preview must not inherit the caller's stdout: `.\dev.ps1 | Select-Object
    # -Last 8` then blocks until the preview exits, because the pipe stays open.
    # `Start-Process` hands the child file handles instead, and returns at once,
    # so the script finishes as soon as the copy is in place.
    $logDir = Join-Path $runDir 'logs'
    New-Item -ItemType Directory -Force -Path $logDir | Out-Null
    $stdoutLog = Join-Path $logDir 'tidemark-dev.out.log'
    $stderrLog = Join-Path $logDir 'tidemark-dev.err.log'
    # The tray's Restart command inherits this environment and starts with no arguments.
    $previousAppData = $env:APPDATA
    $previousInstance = $env:TIDEMARK_SINGLE_INSTANCE_NAME
    try {
        $env:APPDATA = $appData
        $env:TIDEMARK_SINGLE_INSTANCE_NAME = $instance
        $preview = Start-Process -FilePath $stagedExe `
            -WorkingDirectory $native `
            -WindowStyle Hidden `
            -RedirectStandardOutput $stdoutLog `
            -RedirectStandardError $stderrLog `
            -PassThru
    } finally {
        $env:APPDATA = $previousAppData
        $env:TIDEMARK_SINGLE_INSTANCE_NAME = $previousInstance
    }
    Write-Output "Started Tidemark test copy (PID $($preview.Id))."
    $preview.Dispose()
} finally {
    $env:CARGO_BUILD_JOBS = $previousJobs
    if ($locked) { $lock.ReleaseMutex() }
    $lock.Dispose()
}
