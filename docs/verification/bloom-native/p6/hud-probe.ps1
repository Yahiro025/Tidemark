param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][string]$SettingsPath,
    [Parameter(Mandatory = $true)][string]$OutFile
)

# Wraps `--bench-hud` so the counters the Rust app cannot read without naming
# Win32 (Private Working Set, handle count, foreground HWND) come from the
# process's own samples at the binary's stdout markers.

Add-Type @"
using System;
using System.Runtime.InteropServices;
public class P6Win32 {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
"@

$proc = Start-Process -FilePath $Exe `
    -ArgumentList '--bench-hud', '--settings-path', $SettingsPath `
    -PassThru -RedirectStandardOutput $OutFile -RedirectStandardError ($OutFile + '.err')
$pid2 = $proc.Id

function Sample-Process([string]$label) {
    $cim = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$pid2" -ErrorAction SilentlyContinue
    $p = Get-Process -Id $pid2 -ErrorAction SilentlyContinue
    [pscustomobject]@{
        Label       = $label
        WsPrivateMb = if ($cim) { [math]::Round($cim.WorkingSetPrivate / 1048576, 2) } else { 0 }
        Handles     = if ($p) { $p.HandleCount } else { 0 }
        Foreground  = [P6Win32]::GetForegroundWindow().ToInt64()
    }
}

$before = $null
$during = $null
$after = $null
$deadline = (Get-Date).AddSeconds(180)
$seen = @{}

while ((Get-Date) -lt $deadline) {
    if (-not (Test-Path $OutFile)) {
        Start-Sleep -Milliseconds 100
        continue
    }
    $text = Get-Content $OutFile -Raw -ErrorAction SilentlyContinue
    if ($text -match 'hud_probe_before' -and -not $seen['before']) {
        $seen['before'] = $true
        Start-Sleep -Milliseconds 400
        $before = Sample-Process 'before'
    }
    if ($text -match 'hud_probe_during_open' -and -not $seen['during']) {
        $seen['during'] = $true
        Start-Sleep -Milliseconds 250
        $during = Sample-Process 'during'
    }
    if ($text -match 'hud_probe_after' -and -not $seen['after']) {
        $seen['after'] = $true
        Start-Sleep -Milliseconds 1500
        $after = Sample-Process 'after'
        break
    }
    if ($proc.HasExited) { break }
    Start-Sleep -Milliseconds 150
}

$proc.WaitForExit(60000) | Out-Null
$proc.WaitForExit()

if ($before) {
    "hud_ws_mb_before=$($before.WsPrivateMb)"
    "hud_handle_before=$($before.Handles)"
    "hud_foreground_before=$($before.Foreground)"
}
if ($during) {
    "hud_ws_mb_during=$($during.WsPrivateMb)"
    "hud_foreground_during=$($during.Foreground)"
}
if ($after) {
    "hud_ws_mb_after=$($after.WsPrivateMb)"
    "hud_handle_after=$($after.Handles)"
}
if ($before -and $after) {
    "hud_ws_delta_mb=$([math]::Round($after.WsPrivateMb - $before.WsPrivateMb, 2))"
    "hud_handle_delta=$($after.Handles - $before.Handles)"
}
if ($before -and $during) {
    "hud_foreground_unchanged=$($before.Foreground -eq $during.Foreground)"
}
$proc.Refresh()
"hud_bench_exit=$($proc.ExitCode)"
