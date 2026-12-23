<#
.SYNOPSIS
    Silica Cluster — Automated Multi-Device Android Fleet Build, Install & Native RPC Bring-Up
.DESCRIPTION
    1. Verifies ANDROID_HOME, root debug.keystore, and optional glslc shader compiler
    2. Compiles :app:assembleDebug (automatically disables Vulkan shader build if glslc is absent)
    3. Detects 1..10 connected Android phones via ADB
    4. Disables Android 12+ Phantom Process Killer on each phone
    5. Installs APK, provisions adb reverse tcp:3000 + triple-port adb forward (50055+i, 51055+i, 52055+i),
       and starts RpcControlActivity in native ggml RPC mode
#>

param(
    [int]$MasterPort = 3000,
    [int]$BaseRpcPort = 50055,
    [switch]$SkipBuild,
    [switch]$HandshakeOnly
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

try {
    Write-Host "==============================================================================" -ForegroundColor Cyan
    Write-Host " Silica Cluster — Android Worker Fleet Build & USB ADB Provisioning (1–10)" -ForegroundColor Cyan
    Write-Host "==============================================================================" -ForegroundColor Cyan

    # 1. Resolve ANDROID_HOME & ADB
    if (-not $env:ANDROID_HOME) {
        $defaultSdk = Join-Path $env:LOCALAPPDATA "Android\Sdk"
        if (Test-Path $defaultSdk) {
            $env:ANDROID_HOME = $defaultSdk
        }
    }
    $adbCmd = Get-Command adb -ErrorAction SilentlyContinue
    if (-not $adbCmd -and $env:ANDROID_HOME) {
        $candidateAdb = Join-Path $env:ANDROID_HOME "platform-tools\adb.exe"
        if (Test-Path $candidateAdb) { $adbCmd = $candidateAdb }
    }
    if (-not $adbCmd) {
        throw "adb not found. Install Android Platform Tools or set ANDROID_HOME."
    }

    # 2. Ensure root debug.keystore exists (required by app/build.gradle.kts signingConfig)
    $rootKeystore = Join-Path $RepoRoot "debug.keystore"
    if (-not (Test-Path $rootKeystore)) {
        $userKeystore = Join-Path $HOME ".android\debug.keystore"
        if (Test-Path $userKeystore) {
            Copy-Item $userKeystore $rootKeystore -Force
            Write-Host "  [Keystore] Copied ~/.android/debug.keystore -> ./debug.keystore" -ForegroundColor Green
        } elseif (Get-Command keytool -ErrorAction SilentlyContinue) {
            & keytool -genkeypair -v -keystore $rootKeystore -storepass android -alias androiddebugkey -keypass android -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US" | Out-Null
            Write-Host "  [Keystore] Generated new ./debug.keystore" -ForegroundColor Green
        }
    }

    # 3. Build Android APK unless -SkipBuild
    $apkPath = Join-Path $RepoRoot "app\build\outputs\apk\debug\app-debug.apk"
    if (-not $SkipBuild) {
        Write-Host "`n[1/4] Building Android Worker APK (:app:assembleDebug)..." -ForegroundColor Yellow
        $hasGlslc = [bool](Get-Command glslc -ErrorAction SilentlyContinue)
        $gradleArgs = @(":app:assembleDebug")
        if (-not $hasGlslc) {
            Write-Host "  [Info] glslc not on PATH -> building with -PsilicaWithVulkan=false (ARM NEON + ggml RPC enabled)" -ForegroundColor DarkYellow
            $gradleArgs += "-PsilicaWithVulkan=false"
        }
        & .\gradlew.bat @gradleArgs
        if ($LASTEXITCODE -ne 0) { throw "Gradle :app:assembleDebug failed" }
    }
    if (-not (Test-Path $apkPath)) {
        throw "APK not found at $apkPath. Run without -SkipBuild first."
    }

    # 4. Enumerate connected ADB devices (up to 10), deduplicating dual USB + wireless debugging entries
    Write-Host "`n[2/4] Enumerating Authorized Android Devices..." -ForegroundColor Yellow
    $rawDevices = & $adbCmd devices
    $byHwSerial = [ordered]@{}
    foreach ($line in ($rawDevices -split "`r?`n" | Select-Object -Skip 1)) {
        if ($line -match "^(\S+)\s+device\s*$") {
            $t = $Matches[1]
            $hw = ((& $adbCmd -s $t shell getprop ro.serialno 2>$null) | Out-String).Trim()
            if (-not $hw) { $hw = $t }
            if (-not $byHwSerial.Contains($hw) -or (($t -notmatch ":") -and ($byHwSerial[$hw] -match ":"))) {
                $byHwSerial[$hw] = $t
            }
        }
    }
    $serials = @($byHwSerial.Values)
    if ($serials.Count -eq 0) {
        throw "No authorized Android devices found via 'adb devices'. Enable USB Debugging and authorize this PC."
    }
    $serials = $serials | Select-Object -First 10
    Write-Host "  [OK] Found $($serials.Count) device(s): $($serials -join ', ')" -ForegroundColor Green

    # 5. Verify Master is reachable before touching phones or calling pairing endpoints
    $masterBaseUrl = "http://127.0.0.1:$MasterPort"
    Write-Host "`n[3/4] Checking Master reachability ($masterBaseUrl/health)..." -ForegroundColor Yellow
    try {
        $null = Invoke-RestMethod -Uri "$masterBaseUrl/health" -TimeoutSec 5
    } catch {
        throw "Master is not reachable at $masterBaseUrl/health. Start Master first with .\scripts\deploy_windows_master.ps1"
    }

    # 6. Provision each device
    Write-Host "Installing APK & Provisioning Triple-Port USB ADB Tunnels..." -ForegroundColor Yellow
    $pkg = "com.aistudio.clusterlab.kxmpzq"
    $activity = "$pkg/com.example.service.RpcControlActivity"
    $clusterSecret = if ($env:CLUSTER_SECRET) { $env:CLUSTER_SECRET } else { "clusterd-default-hmac-key" }

    function Invoke-SilicaPairingClaim([string]$Label) {
        $headers = @{ Accept = "application/json" }
        if ($env:CLUSTER_API_TOKEN) {
            $headers["Authorization"] = "Bearer $($env:CLUSTER_API_TOKEN)"
        }
        $qr = Invoke-RestMethod -Uri "$masterBaseUrl/api/network/wifi-direct/qr" -Headers $headers -Method Get -TimeoutSec 8
        $code = $qr.qr.pairingCode
        if (-not $code) { throw "Master QR response did not include a pairing code" }
        $body = @{ code = $code; label = $Label } | ConvertTo-Json
        # Claim is public but rate-limited to 10 claims/min per source IP
        # (wall-clock minute bucket), so back off past the window on 429.
        for ($attempt = 1; $attempt -le 3; $attempt++) {
            try {
                $claim = Invoke-RestMethod -Uri "$masterBaseUrl/api/pairing/claim" -Method Post -ContentType "application/json" -Body $body -TimeoutSec 8
                if ($claim.ok -and $claim.deviceToken -and $claim.workerControlToken) {
                    return $claim
                }
                throw "Pairing claim missing per-device tokens"
            } catch {
                $status = 0
                try { $status = [int]$_.Exception.Response.StatusCode } catch {}
                if ($status -eq 429 -and $attempt -lt 3) {
                    Write-Host "  [WARN] Pairing claim rate-limited; waiting for the per-minute window..." -ForegroundColor DarkYellow
                    Start-Sleep -Seconds 30
                    continue
                }
                throw
            }
        }
    }

    function Get-FreeAdbPortTriple([string]$Serial, [int]$BasePort, [System.Collections.Generic.HashSet[int]]$UsedPorts) {
        $pkgInfo = ((& $adbCmd -s $Serial shell dumpsys package $pkg 2>$null) | Out-String)
        $appUid = $null
        if ($pkgInfo -match "(?:userId|appId)=(\d+)") { $appUid = [int]$Matches[1] }
        $tcpDump = ((& $adbCmd -s $Serial shell "cat /proc/net/tcp /proc/net/tcp6" 2>$null) | Out-String)
        $busy = New-Object 'System.Collections.Generic.HashSet[int]'
        foreach ($line in ($tcpDump -split "`r?`n")) {
            $cols = ($line.Trim() -split "\s+")
            if ($cols.Count -lt 8 -or $cols[0] -eq "sl") { continue }
            $st = 0
            try { $st = [Convert]::ToInt32($cols[3], 16) } catch { continue }
            if (($st -band 0x0F) -ne 0x0A) { continue }
            $portHex = ($cols[1] -split ":")[-1]
            $port = 0; $uid = -1
            try { $port = [Convert]::ToInt32($portHex, 16); $uid = [int]$cols[7] } catch { continue }
            if ($port -gt 0 -and ($null -eq $appUid -or $uid -ne $appUid)) { [void]$busy.Add($port) }
        }
        for ($cand = $BasePort; $cand -le ($BasePort + 80); $cand++) {
            $triple = @($cand, ($cand + 1000), ($cand + 2000))
            if (-not ($triple | Where-Object { $UsedPorts.Contains($_) -or $busy.Contains($_) })) {
                foreach ($p in $triple) { [void]$UsedPorts.Add($p) }
                return $cand
            }
        }
        throw "No free ADB port triple found on device $Serial in range $BasePort..$($BasePort + 80)"
    }

    $usedPorts = New-Object 'System.Collections.Generic.HashSet[int]'
    for ($i = 0; $i -lt $serials.Count; $i++) {
        $serial = $serials[$i]
        $controlPort = Get-FreeAdbPortTriple $serial $BaseRpcPort $usedPorts
        $ggmlRpcPort = $controlPort + 1000
        $httpControlPort = $controlPort + 2000
        Write-Host "  -> [$($i + 1)/$($serials.Count)] Device $serial (v11 :$controlPort, ggml-rpc :$ggmlRpcPort, http :$httpControlPort)" -ForegroundColor Cyan

        # Disable Android 12+ Phantom Process Killer
        & $adbCmd -s $serial shell "/system/bin/settings put global settings_enable_monitor_phantom_procs false" 2>&1 | Out-Null

        # Install APK (--no-streaming prevents Windows ADB hangs)
        & $adbCmd -s $serial install -r --no-streaming $apkPath | Out-Null

        # Configure reverse tunnel for Master API and forward tunnels for v11 + ggml RPC + HTTP control
        & $adbCmd -s $serial reverse "tcp:$MasterPort" "tcp:$MasterPort" | Out-Null
        & $adbCmd -s $serial forward "tcp:$controlPort" "tcp:$controlPort" | Out-Null
        & $adbCmd -s $serial forward "tcp:$ggmlRpcPort" "tcp:$ggmlRpcPort" | Out-Null
        & $adbCmd -s $serial forward "tcp:$httpControlPort" "tcp:$httpControlPort" | Out-Null

        # Launch RpcControlActivity with per-device data-plane and worker-control
        # tokens issued via pairing (never forward the master admin token).
        & $adbCmd -s $serial shell am force-stop $pkg | Out-Null
        $claim = Invoke-SilicaPairingClaim "android:$serial"
        $secretArgs = @(
            "--es", "extra_cluster_secret", $clusterSecret,
            "--es", "extra_api_token", $claim.deviceToken,
            "--es", "extra_worker_control_token", $claim.workerControlToken
        )
        if ($claim.hmacKey) {
            $secretArgs += @("--es", "extra_hmac_key", $claim.hmacKey)
        }
        if ($HandshakeOnly) {
            & $adbCmd -s $serial shell am start -n $activity `
                --ei extra_rpc_port $controlPort `
                --ez extra_force_embedded_rpc true `
                @secretArgs | Out-Null
        } else {
            & $adbCmd -s $serial shell am start -n $activity `
                --ei extra_rpc_port $controlPort `
                --ez extra_native_rpc true `
                --ez extra_force_embedded_rpc false `
                @secretArgs | Out-Null
        }
    }

    Write-Host "`n[4/4] Verifying Worker Registration with Master (http://127.0.0.1:$MasterPort)..." -ForegroundColor Yellow
    Start-Sleep -Seconds 3
    try {
        $hwHeaders = @{ Accept = "application/json" }
        if ($env:CLUSTER_API_TOKEN) {
            $hwHeaders["Authorization"] = "Bearer $($env:CLUSTER_API_TOKEN)"
        }
        $hw = Invoke-RestMethod -Uri "$masterBaseUrl/api/cluster/hardware" -Headers $hwHeaders -TimeoutSec 5
        $count = $hw.verifiedWorkers.Count
        Write-Host "  [OK] Master verified $count active worker(s)." -ForegroundColor Green
        foreach ($w in $hw.verifiedWorkers) {
            Write-Host "       - $($w.node_id) (:$($w.rpc_port) / ggml :$($w.ggml_rpc_port), nativeRpcReady=$($w.native_rpc_ready), RTT=$($w.rtt_p95_ms)ms)" -ForegroundColor Green
        }
    } catch {
        Write-Host "  [Info] Master not yet running on port $MasterPort. Start Master with .\scripts\deploy_windows_master.ps1" -ForegroundColor DarkYellow
    }
} finally {
    Pop-Location
}
