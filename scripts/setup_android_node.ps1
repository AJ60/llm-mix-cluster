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
$apiToken = if ($env:CLUSTER_API_TOKEN) { $env:CLUSTER_API_TOKEN } else { "" }
$masterPort = if ($env:MASTER_PORT) { [int]$env:MASTER_PORT } else { 3000 }
$basePort = if ($env:BASE_RPC_PORT) { [int]$env:BASE_RPC_PORT } else { 50055 }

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

$targets = @($dedup.Values)
for ($i = 0; $i -lt $targets.Count; $i++) {
    $target = $targets[$i]
    $controlPort = $basePort + $i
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
    $argsList = @(
        "-s", $target, "shell", "am", "start", "-n", $activity,
        "--ei", "extra_rpc_port", "$controlPort",
        "--ez", "extra_native_rpc", "true",
        "--ez", "extra_force_embedded_rpc", "false",
        "--es", "extra_cluster_secret", $secret
    )
    if ($apiToken) {
        $argsList += @("--es", "extra_api_token", $apiToken)
    }
    & adb @argsList | Out-Null
}

Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "Provisioned $($targets.Count) Android node(s) with triple-port tunnels." -ForegroundColor Green
Write-Host "==========================================================" -ForegroundColor Cyan
