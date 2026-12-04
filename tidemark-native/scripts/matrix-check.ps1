<#
.SYNOPSIS
    P7 matrix gate: runs the hardening tests and checks surface captures.

.DESCRIPTION
    Runs `cargo test --locked --test p7_hardening`, which covers
    pixel_diff_reports_every_changed_rect, soak_parser_rejects_missing_samples,
    matrix_covers_four_scales_and_three_modes, and
    shot_fallback_uses_desktop_crop_when_printwindow_is_black.

    With -Capture, it also runs `tidemark.exe --shot-all <OutDir>` against a
    temporary settings file and an isolated quota fixture, then verifies every
    PNG is non-empty and has a non-zero non-black ratio. A blank capture is a
    failure, not a pass.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\matrix-check.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\matrix-check.ps1 -Capture -OutDir ..\docs\verification\tidemark-native\p7
#>
param(
    [string]$Exe = (Join-Path $PSScriptRoot '..\target\release\tidemark.exe'),
    [string]$Fixture = (Join-Path $PSScriptRoot '..\tests\fixtures\quota\all_11.json'),
    [string]$OutDir = (Join-Path $PSScriptRoot '..\docs\verification\tidemark-native\p7'),
    [switch]$Capture
)

$ErrorActionPreference = 'Stop'
$crateRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$failures = New-Object System.Collections.Generic.List[string]

# Keep the build within the 2-job budget this repository uses everywhere.
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }

Write-Output '=== P7 hardening tests ==='
Push-Location $crateRoot
try {
    & cargo test --locked --test p7_hardening
    if ($LASTEXITCODE -ne 0) { $failures.Add("cargo test --test p7_hardening failed ($LASTEXITCODE)") }
}
finally {
    Pop-Location
}

if ($Capture) {
    $Exe = (Resolve-Path $Exe).Path
    $Fixture = (Resolve-Path $Fixture).Path
    $tempRoot = Join-Path $env:TEMP 'tidemark-p7'
    New-Item -ItemType Directory -Force $tempRoot | Out-Null
    New-Item -ItemType Directory -Force $OutDir | Out-Null
    $settings = Join-Path $tempRoot 'settings-capture.json'
    # Seed the rounded-top look the P8 sign-off compares against. A fresh
    # default settings file has corners disabled, which captures a square pill.
    Set-Content -Path $settings -Value '{"tidemark-corners-enabled": true}' -Encoding ASCII

    Write-Output ''
    Write-Output '=== --shot-all capture ==='
    $process = $null
    # Keep the capture off the desktop instance's mutex.
    $previousInstanceName = $env:TIDEMARK_SINGLE_INSTANCE_NAME
    $env:TIDEMARK_SINGLE_INSTANCE_NAME = 'TidemarkProbe-' + $PID
    try {
        $arguments = @('--shot-all', (Resolve-Path $OutDir).Path, '--settings-path', $settings, '--quota-fixture', $Fixture)
        $process = Start-Process -FilePath $Exe -ArgumentList $arguments -PassThru
        $null = $process.WaitForExit(60000)
        if (-not $process.HasExited) {
            $process.Kill()
            $null = $process.WaitForExit(5000)
            $failures.Add('--shot-all did not finish within 60 s')
        }
        elseif ($process.ExitCode -ne 0) {
            $failures.Add("--shot-all exited $($process.ExitCode)")
        }
    }
    finally {
        if ($process -and -not $process.HasExited) {
            $process.Kill()
            $null = $process.WaitForExit(5000)
        }
        if ($null -ne $previousInstanceName) {
            $env:TIDEMARK_SINGLE_INSTANCE_NAME = $previousInstanceName
        }
        else {
            Remove-Item Env:TIDEMARK_SINGLE_INSTANCE_NAME -ErrorAction SilentlyContinue
        }
    }

    Add-Type -AssemblyName System.Drawing
    $captures = @(Get-ChildItem $OutDir -Filter *.png | Sort-Object Name)
    if ($captures.Count -eq 0) { $failures.Add("no PNG captures in $OutDir") }
    foreach ($file in $captures) {
        $bitmap = [System.Drawing.Bitmap]::new($file.FullName)
        try {
            $nonBlack = 0
            $total = 0
            for ($y = 0; $y -lt $bitmap.Height; $y += 4) {
                for ($x = 0; $x -lt $bitmap.Width; $x += 4) {
                    $pixel = $bitmap.GetPixel($x, $y)
                    $total++
                    if ($pixel.R -gt 8 -or $pixel.G -gt 8 -or $pixel.B -gt 8) { $nonBlack++ }
                }
            }
            $ratio = if ($total -gt 0) { [math]::Round(100.0 * $nonBlack / $total, 2) } else { 0.0 }
            Write-Output ("{0}={1}x{2} non_black={3}% bytes={4}" -f $file.Name, $bitmap.Width, $bitmap.Height, $ratio, $file.Length)
            if ($file.Length -eq 0) { $failures.Add("$($file.Name) is empty") }
            if ($ratio -le 0) { $failures.Add("$($file.Name) is entirely black") }
        }
        finally {
            $bitmap.Dispose()
        }
    }
}

$stray = @(Get-Process tidemark -ErrorAction SilentlyContinue)
Write-Output ''
Write-Output ("stray_processes={0}" -f $stray.Count)
if ($stray.Count -gt 0) { $failures.Add("$($stray.Count) tidemark process(es) left running") }

Write-Output ''
if ($failures.Count -eq 0) {
    Write-Output 'RESULT: PASS'
    exit 0
}
Write-Output 'RESULT: FAIL'
$failures | ForEach-Object { Write-Output ("  - {0}" -f $_) }
exit 1
