# ==============================================================================
# scripts/setup_android_node.ps1
# Triple-Port Android Worker Node Setup & Registration for Silica Cluster
# ==============================================================================

Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "  Silica Cluster - Android Worker Node Automatic Setup    " -ForegroundColor Cyan
Write-Host "==========================================================" -ForegroundColor Cyan

$pkg = "com.aistudio.clusterlab.kxmpzq"
$activity = "$pkg/com.example.service.RpcControlActivity"
$secret = if ($env:CLUSTER_SECRET) { $env:CLUSTER_SECRET } else { "clusterd-default-hmac-key" }
$masterPort = if ($env:MASTER_PORT) { [int]$env:MASTER_PORT } else { 3000 }
$basePort = if ($env:BASE_RPC_PORT) { [int]$env:BASE_RPC_PORT } else { 50055 }
$masterBaseUrl = "http://127.0.0.1:$masterPort"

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
                Write-Host "[WARN] Pairing claim rate-limited; waiting for the per-minute window..." -ForegroundColor DarkYellow
                Start-Sleep -Seconds 30
                continue
            }
            throw
        }
    }
}

$rawTargets = @()
foreach ($line in ((adb devices) -split "`r?`n" | Select-Object -Skip 1)) {
    if ($line -match "^(\S+)\s+device\s*$") {
        $rawTargets += $Matches[1]
    }
}
if ($rawTargets.Count -eq 0) {
    Write-Host "[ERROR] No authorized Android device connected via ADB!" -ForegroundColor Red
    exit 1
}

# Deduplicate dual USB + wireless ADB entries by get-serialno, preferring USB targets.
$dedup = [ordered]@{}
foreach ($t in $rawTargets) {
    $hw = ((adb -s $t get-serialno 2>$null) | Out-String).Trim()
    if (-not $hw) { $hw = $t }
    $isWireless = ($t -match ":")
    if (-not $dedup.Contains($hw) -or ((-not $isWireless) -and ($dedup[$hw] -match ":"))) {
        $dedup[$hw] = $t
    }
}

function Get-FreeAdbPort([string]$Serial, [int]$BasePort, [System.Collections.Generic.HashSet[int]]$UsedPorts) {
    $pkgInfo = ((adb -s $Serial shell dumpsys package $pkg 2>$null) | Out-String)
    $appUid = $null
    if ($pkgInfo -match "(?:userId|appId)=(\d+)") { $appUid = [int]$Matches[1] }
    $tcpDump = ((adb -s $Serial shell "cat /proc/net/tcp /proc/net/tcp6" 2>$null) | Out-String)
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
$targets = @($dedup.Values)
for ($i = 0; $i -lt $targets.Count; $i++) {
    $target = $targets[$i]
    $controlPort = Get-FreeAdbPort $target $basePort $usedPorts
    $ggmlPort = $controlPort + 1000
    $httpPort = $controlPort + 2000

    Write-Host "[OK] Provisioning Android device ($($i + 1)/$($targets.Count)): $target (v11=$controlPort, ggml=$ggmlPort, http=$httpPort)" -ForegroundColor Green

    adb -s $target shell "/system/bin/settings put global settings_enable_monitor_phantom_procs false" 2>$null | Out-Null
    adb -s $target shell "pkill -9 -f com.silica.cluster.WorkerNode 2>/dev/null; rm -f /data/local/tmp/silica_worker.dex 2>/dev/null" | Out-Null

    adb -s $target reverse "tcp:$masterPort" "tcp:$masterPort" 2>$null | Out-Null
    adb -s $target forward "tcp:$controlPort" "tcp:$controlPort" 2>$null | Out-Null
    adb -s $target forward "tcp:$ggmlPort" "tcp:$ggmlPort" 2>$null | Out-Null
    adb -s $target forward "tcp:$httpPort" "tcp:$httpPort" 2>$null | Out-Null

    adb -s $target shell am force-stop $pkg 2>$null | Out-Null
    $claim = Invoke-SilicaPairingClaim "android:$target"
    $argsList = @(
        "-s", $target, "shell", "am", "start", "-n", $activity,
        "--ei", "extra_rpc_port", "$controlPort",
        "--ez", "extra_native_rpc", "true",
        "--ez", "extra_force_embedded_rpc", "false",
        "--es", "extra_cluster_secret", $secret,
        "--es", "extra_api_token", $claim.deviceToken,
        "--es", "extra_worker_control_token", $claim.workerControlToken
    )
    if ($claim.hmacKey) {
        $argsList += @("--es", "extra_hmac_key", $claim.hmacKey)
    }
    & adb @argsList | Out-Null
}

Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "Provisioned $($targets.Count) Android node(s) with triple-port tunnels." -ForegroundColor Green
Write-Host "==========================================================" -ForegroundColor Cyan
