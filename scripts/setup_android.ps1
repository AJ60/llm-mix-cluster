<#
.SYNOPSIS
    Automated Host Setup for Android Node(s) over USB ADB or LAN
.DESCRIPTION
    1. Verifies ADB connection and detects 1..10 connected Android devices
    2. Disables Android's Phantom Process Killer (Android 12/13/14/15/16+)
    3. Forwards v10 control (50055+i), ggml tensor RPC (51055+i) and HTTP worker-control (52055+i) ports over USB
    4. Sets adb reverse tcp:3000 tcp:3000 for Master registration
#>

param(
    [int]$BaseRpcPort = 50055,
    [int]$MasterPort = 3000
)

Write-Host "==================================================================" -ForegroundColor Cyan
Write-Host " Silica Cluster — Android Worker Setup & Triple-Port USB ADB Tunnel" -ForegroundColor Cyan
Write-Host "==================================================================" -ForegroundColor Cyan

# 1. Verify ADB presence
$adbCmd = Get-Command adb -ErrorAction SilentlyContinue
if (-not $adbCmd) {
    $platformTools = Join-Path $env:LOCALAPPDATA "Android\Sdk\platform-tools\adb.exe"
    if (Test-Path $platformTools) {
        $adbCmd = $platformTools
    } else {
        Write-Error "adb command not found. Please install Android Platform Tools or add it to PATH."
        exit 1
    }
}

# 2. Check connected devices
Write-Host "[1/4] Checking connected Android devices via ADB..." -ForegroundColor Yellow
$devicesOutput = & $adbCmd devices
Write-Host $devicesOutput

$serials = @()
foreach ($line in ($devicesOutput -split "`r?`n" | Select-Object -Skip 1)) {
    if ($line -match "^(\S+)\s+device\s*$") {
        $serials += $Matches[1]
    }
}
if ($serials.Count -eq 0) {
    Write-Warning "No authorized Android device found over USB. Ensure USB Debugging is ON and authorized."
    exit 1
}

# 3. Configure each device
Write-Host "[2/4] Disabling Android Phantom Process Killer & configuring USB tunnels..." -ForegroundColor Yellow
for ($i = 0; $i -lt $serials.Count; $i++) {
    $serial = $serials[$i]
    $controlPort = $BaseRpcPort + $i
    $ggmlPort = $controlPort + 1000
    $httpControlPort = $controlPort + 2000
    try {
        & $adbCmd -s $serial shell "/system/bin/settings put global settings_enable_monitor_phantom_procs false" 2>&1 | Out-Null
    } catch {}
    & $adbCmd -s $serial reverse "tcp:$MasterPort" "tcp:$MasterPort" | Out-Null
    & $adbCmd -s $serial forward "tcp:$controlPort" "tcp:$controlPort" | Out-Null
    & $adbCmd -s $serial forward "tcp:$ggmlPort" "tcp:$ggmlPort" | Out-Null
    & $adbCmd -s $serial forward "tcp:$httpControlPort" "tcp:$httpControlPort" | Out-Null
    Write-Host "      Device $serial -> reverse :$MasterPort, forward v10 :$controlPort, ggml :$ggmlPort, http :$httpControlPort" -ForegroundColor Green
}

# 4. Summary
Write-Host "[4/4] Android Worker Fleet Ready!" -ForegroundColor Green
Write-Host "------------------------------------------------------------------"
Write-Host " For full APK build + launch, run: .\scripts\deploy_android_fleet.ps1" -ForegroundColor Cyan
Write-Host "------------------------------------------------------------------"
