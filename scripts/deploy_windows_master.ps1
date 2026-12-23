<#
.SYNOPSIS
    Silica Cluster — Windows 10/11 Master Coordinator Build, Hardening & Launch Script
.DESCRIPTION
    1. Verifies NVIDIA CUDA GPU (nvidia-smi), Node.js, Rust (cargo/rustfmt), and llama-server.exe
    2. Builds embedded React 19 Web UI (npm run build:client) and runs TypeScript lint gate
    3. Verifies Rust formatting (cargo fmt --check) and compiles release clusterd.exe
    4. Provisions Windows Defender Firewall rules for TCP 3000,8080,50052-50069,51055-51064 & UDP 50050
    5. Auto-connects any attached USB Android phones (triple-port 50055+i / 51055+i / 52055+i) and launches clusterd.exe
#>

param(
    [int]$Port = 3000,
    [switch]$LanBind,
    [switch]$BuildOnly,
    [switch]$SkipTests,
    [string]$LlamaServerPath = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

try {
    Write-Host "==============================================================================" -ForegroundColor Cyan
    Write-Host " Silica Cluster — Windows 10/11 Native Rust Master (clusterd.exe) Deployment" -ForegroundColor Cyan
    Write-Host "==============================================================================" -ForegroundColor Cyan

    # 1. Hardware & Toolchain Pre-Flight
    Write-Host "`n[1/5] Probing Windows Host Hardware & Toolchains..." -ForegroundColor Yellow
    $nvidiaSmi = Get-Command nvidia-smi -ErrorAction SilentlyContinue
    if ($nvidiaSmi) {
        $gpuInfo = & nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version --format=csv,noheader
        Write-Host "  [GPU] NVIDIA CUDA detected: $gpuInfo" -ForegroundColor Green
    } else {
        Write-Warning "  [GPU] nvidia-smi not found on PATH; falling back to Vulkan/CPU device discovery."
    }

    foreach ($cmd in @("node", "npm", "cargo")) {
        if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
            throw "Required tool '$cmd' not found on PATH."
        }
    }

    if ($LlamaServerPath) {
        if (Test-Path $LlamaServerPath) {
            $env:SILICA_LLAMA_SERVER_BINARY = (Resolve-Path $LlamaServerPath).Path
        } else {
            Write-Warning "  [Engine] -LlamaServerPath '$LlamaServerPath' does not exist; falling back to PATH/env discovery."
        }
    } elseif (-not $env:SILICA_LLAMA_SERVER_BINARY) {
        $foundLlama = Get-Command llama-server -ErrorAction SilentlyContinue
        if ($foundLlama) {
            $env:SILICA_LLAMA_SERVER_BINARY = $foundLlama.Source
        }
    }
    if ($env:SILICA_LLAMA_SERVER_BINARY) {
        Write-Host "  [Engine] llama-server binary: $($env:SILICA_LLAMA_SERVER_BINARY)" -ForegroundColor Green
    } else {
        Write-Warning "  [Engine] llama-server.exe not on PATH. Set `$env:SILICA_LLAMA_SERVER_BINARY or pass -LlamaServerPath."
    }

    # 2. Build Embedded Web Client & Typecheck
    Write-Host "`n[2/5] Building Embedded Web UI (dist/) & Running TypeScript Lint Gate..." -ForegroundColor Yellow
    & npm run build:client
    if ($LASTEXITCODE -ne 0) { throw "npm run build:client failed" }
    & npm run lint
    if ($LASTEXITCODE -ne 0) { throw "npm run lint failed" }

    # 3. Rust Format Check & Release Binary Compilation
    Write-Host "`n[3/5] Checking Rust Formatting & Building Release clusterd.exe..." -ForegroundColor Yellow
    & cargo fmt --manifest-path silica-core/Cargo.toml -- --check
    if ($LASTEXITCODE -ne 0) {
        Write-Warning "  cargo fmt --check reported formatting differences; auto-formatting silica-core..."
        & cargo fmt --manifest-path silica-core/Cargo.toml
    }
    & cargo build --manifest-path silica-core/Cargo.toml --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }

    if (-not $SkipTests) {
        Write-Host "  Running Rust unit tests (cargo test)..." -ForegroundColor Yellow
        & cargo test --manifest-path silica-core/Cargo.toml
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
    }

    $ClusterdExe = Join-Path $RepoRoot "silica-core\target\release\clusterd.exe"
    if (-not (Test-Path $ClusterdExe)) {
        throw "Expected release binary not found at $ClusterdExe"
    }
    Write-Host "  [OK] Built native binary: $ClusterdExe" -ForegroundColor Green

    # 4. Windows Defender Firewall Rules
    Write-Host "`n[4/5] Configuring Windows Defender Firewall Rules..." -ForegroundColor Yellow
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        netsh advfirewall firewall delete rule name="SilicaCluster-TCP" 2>&1 | Out-Null
        netsh advfirewall firewall delete rule name="SilicaCluster-UDP" 2>&1 | Out-Null
        netsh advfirewall firewall add rule name="SilicaCluster-TCP" dir=in action=allow protocol=TCP localport="$Port,8080,50052-50069,51055-51064,52055-52064" 2>&1 | Out-Null
        $tcpRc = $LASTEXITCODE
        netsh advfirewall firewall add rule name="SilicaCluster-UDP" dir=in action=allow protocol=UDP localport="50050" 2>&1 | Out-Null
        $udpRc = $LASTEXITCODE
        if ($tcpRc -eq 0 -and $udpRc -eq 0) {
            Write-Host "  [OK] Firewall rules configured for TCP $Port,8080,50052-50069,51055-51064,52055-52064 & UDP 50050." -ForegroundColor Green
        } else {
            Write-Warning "  Could not update Windows Firewall (run PowerShell as Administrator for LAN workers)."
        }
    } catch {
        Write-Warning "  Could not update Windows Firewall (run PowerShell as Administrator for LAN workers)."
    } finally {
        $ErrorActionPreference = $prevEap
    }

    # 5. Bind & Security Configuration
    $BindHost = "127.0.0.1"
    if ($LanBind) {
        $BindHost = "0.0.0.0"
        if (-not $env:CLUSTER_API_TOKEN) {
            $bytes = New-Object byte[] 24
            $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
            try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
            $env:CLUSTER_API_TOKEN = ($bytes | ForEach-Object { $_.ToString("x2") }) -join ""
            Write-Host "  [Auth] Generated CLUSTER_API_TOKEN for LAN bind: $($env:CLUSTER_API_TOKEN)" -ForegroundColor Cyan
        }
    }
    if (-not $env:CLUSTER_SECRET -or $env:CLUSTER_SECRET -eq "clusterd-default-hmac-key") {
        if ($LanBind) {
            $sbytes = New-Object byte[] 24
            $srng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
            try { $srng.GetBytes($sbytes) } finally { $srng.Dispose() }
            $env:CLUSTER_SECRET = ($sbytes | ForEach-Object { $_.ToString("x2") }) -join ""
            Write-Host "  [Auth] Generated CLUSTER_SECRET for LAN bind: $($env:CLUSTER_SECRET)" -ForegroundColor Cyan
        } elseif (-not $env:CLUSTER_SECRET) {
            $env:CLUSTER_SECRET = "clusterd-default-hmac-key"
        }
    }
    $env:CLUSTER_ADB_AUTOCONNECT = "1"

    if ($BuildOnly) {
        Write-Host "`n[5/5] BuildOnly complete. Launch whenever ready with:" -ForegroundColor Green
        Write-Host "  $ClusterdExe master --bind $BindHost --port $Port" -ForegroundColor Cyan
        return
    }

    Write-Host "`n[5/5] Starting Silica Cluster Master Coordinator..." -ForegroundColor Green
    if ($LanBind) {
        Write-Host "  Web UI (LAN Auth): http://127.0.0.1:$Port/#apiToken=$($env:CLUSTER_API_TOKEN)" -ForegroundColor Cyan
    } else {
        Write-Host "  Web UI (Local)   : http://127.0.0.1:$Port" -ForegroundColor Cyan
    }
    & $ClusterdExe master --bind $BindHost --port $Port
} finally {
    Pop-Location
}
