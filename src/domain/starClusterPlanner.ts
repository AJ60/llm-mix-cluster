import {
  BackendTuningConfig,
  ClusterMode,
  ClusterTierCode,
  CompatibilityIssue,
  CompatibilityReport,
  ConnectedDeviceInfo,
  DEFAULT_THERMAL_LIMITS,
  DeviceTelemetryState,
  FitVerdict,
  GgufModelPreset,
  LearnedEmaProfile,
  LiveHardwareProbe,
  PlannedStarNode,
  StarClusterNode,
  StarClusterPlan,
  ThermalLimits,
  ThermalState,
  ThermalStatus,
} from '../types/starCluster';
import { buildNonUniformLayerProfiles } from '../data/localModelsScanner';
import {
  classifyNodeAccelerationProfile,
  createDefaultBackendTuningConfig,
  estimateKvCacheMb,
  isImportanceMatrixQuant,
  isLegacyDesktopGpuName,
  isNativeTernaryQuant,
} from './backendTuner';

export function computeAndroidSafeCap(
  totalMb: number,
  availMb: number,
  capPct = 45,
  reserveMb = 512
): number {
  if (!Number.isFinite(totalMb) || !Number.isFinite(availMb) || totalMb <= 0 || availMb <= 768) {
    return 0;
  }
  const boundedPct = Math.min(50, Math.max(25, capPct));
  const pctCap = Math.floor((totalMb * boundedPct) / 100);
  const reserve = Math.min(256, Math.floor(availMb * 0.15));
  const availGuard = Math.max(0, Math.floor(availMb * 0.8) - reserve);
  const headroomCap = Math.max(0, availMb - Math.max(512, reserveMb));
  return Math.max(0, Math.min(pctCap, availGuard, headroomCap));
}

export function computeDesktopSafeCap(availMb: number, reserveMb = 1024): number {
  if (!Number.isFinite(availMb) || availMb <= 0) return 0;
  const effectiveReserve = Math.max(256, Math.max(0, reserveMb));
  return Math.max(0, Math.floor(availMb - effectiveReserve));
}

export function computeVramSafeCap(rawFreeVramMb: number, isWindows = false, isLegacyGpu = false): number {
  if (rawFreeVramMb <= 0) return 0;
  const reserveRatio = isLegacyGpu ? 0.15 : isWindows ? 0.12 : 0.08;
  const reserveFloor = isLegacyGpu ? 512 : isWindows ? 512 : 256;
  const reserve = Math.max(reserveFloor, Math.floor(rawFreeVramMb * reserveRatio));
  return Math.max(0, rawFreeVramMb - reserve);
}

export function getTransportPriorityRank(linkType: StarClusterNode['linkType']): number {
  switch (linkType) {
    case 'Local':
      return 0;
    case 'Thunderbolt 4 / USB4':
      return 1;
    case 'Ethernet 10G':
      return 2;
    case 'Ethernet 2.5G':
      return 3;
    case 'Ethernet 1G Switch':
      return 4;
    case 'USB-C 3.2 SuperSpeed':
      return 5;
    case 'USB-C Tunnel':
    case 'USB RNDIS':
      return 6;
    case 'Wi-Fi Direct P2P':
    case 'Wi-Fi 5GHz':
      return 7;
    case 'Wi-Fi LAN':
      return 8;
    case 'Wi-Fi 2.4GHz':
      return 9;
    case 'WebGPU Browser':
    default:
      return 10;
  }
}

export function scoreClusterNode(node: StarClusterNode, emaMultiplier = 1.0): number {
  const vramBonus = 1 + (Math.max(0, node.vramFreeMb) / 1024) * 0.22;
  const linkBonus =
    node.linkType === 'Local'
      ? 1.4
      : node.linkType === 'Thunderbolt 4 / USB4'
        ? 1.32
        : node.linkType === 'Ethernet 10G'
          ? 1.24
          : node.linkType === 'USB-C 3.2 SuperSpeed' ||
              node.linkType === 'USB-C Tunnel' ||
              node.linkType === 'USB RNDIS'
            ? 1.18
            : node.linkType === 'Ethernet 2.5G' || node.linkType === 'Ethernet 1G Switch'
              ? 1.14
              : node.linkType === 'Wi-Fi Direct P2P' || node.linkType === 'Wi-Fi 5GHz'
                ? 1.04
                : node.linkType === 'Wi-Fi LAN'
                  ? 0.88
                  : node.linkType === 'Wi-Fi 2.4GHz'
                    ? 0.64
                    : 0.82; // WebGPU Browser
  const num =
    (0.7 * node.memBwGbps + 10.0 * node.computeTflops) * vramBonus * linkBonus * emaMultiplier;
  const den = 1.0 + 0.15 * Math.max(0.1, node.rttMs) + 2.0 * node.pktLossPct;
  return Number((num / Math.max(0.01, den)).toFixed(2));
}

export function evaluateNodeThermal(
  node: StarClusterNode,
  limits: ThermalLimits = DEFAULT_THERMAL_LIMITS
): ThermalStatus {
  const isAndroid = node.platform === 'Android';
  const hasGpu = node.vramFreeMb > 0;

  if (isAndroid) {
    if (node.tempC >= limits.androidCritC) {
      return {
        state: 'EMERGENCY_OFFLOAD',
        capacityScale: 0,
        reason: `Device ${node.tempC.toFixed(1)}°C >= ${limits.androidCritC}°C critical ceiling (0 layers)`,
        cooldownRemainingS: limits.cooldownHoldSecs,
      };
    }
    if (node.tempC >= limits.androidShedC) {
      return {
        state: 'SHED_25',
        capacityScale: 0.75,
        reason: `Device ${node.tempC.toFixed(1)}°C >= ${limits.androidShedC}°C shed limit (-25% load)`,
        cooldownRemainingS: 0,
      };
    }
    if (node.tempC >= limits.androidWarnC) {
      return {
        state: 'WARN',
        capacityScale: 0.9,
        reason: `Device warming at ${node.tempC.toFixed(1)}°C`,
        cooldownRemainingS: 0,
      };
    }
    return {
      state: 'COOL',
      capacityScale: 1.0,
      reason: `Cool & steady at ${node.tempC.toFixed(1)}°C`,
      cooldownRemainingS: 0,
    };
  }

  const critLimit = hasGpu ? limits.gpuCritC : limits.cpuCritC;
  const shedLimit = hasGpu ? limits.gpuShedC : limits.cpuShedC;
  const warnLimit = hasGpu ? limits.gpuWarnC : limits.cpuWarnC;

  if (node.tempC >= critLimit) {
    return {
      state: 'EMERGENCY_OFFLOAD',
      capacityScale: 0,
      reason: `Thermal critical (${node.tempC.toFixed(1)}°C >= ${critLimit}°C) — offloaded`,
      cooldownRemainingS: limits.cooldownHoldSecs,
    };
  }
  if (node.tempC >= shedLimit) {
    return {
      state: 'SHED_25',
      capacityScale: 0.75,
      reason: `Thermal shed (${node.tempC.toFixed(1)}°C >= ${shedLimit}°C) — 75% capacity`,
      cooldownRemainingS: 0,
    };
  }
  if (node.tempC >= warnLimit) {
    return {
      state: 'WARN',
      capacityScale: 0.9,
      reason: `Warm (${node.tempC.toFixed(1)}°C) — monitoring`,
      cooldownRemainingS: 0,
    };
  }
  return {
    state: 'COOL',
    capacityScale: 1.0,
    reason: `Nominal thermal envelope (${node.tempC.toFixed(1)}°C)`,
    cooldownRemainingS: 0,
  };
}

/**
 * Builds the Live Cluster node list strictly from real verified hardware.
 * In LIVE_CLUSTER mode, offline or unverified nodes are NEVER shown as connected.
 */
/**
 * Identifies whether two worker records belong to the same physical Android device
 * (e.g. ADB loopback aliases, different daemon registrations, or similar model names).
 */
export function isSameAndroidWorker(
  a: { platform?: string; ip?: string; id?: string; model?: string; label?: string; rpcPort?: number },
  b: { platform?: string; ip?: string; id?: string; model?: string; label?: string; rpcPort?: number }
): boolean {
  // Both nodes MUST be Android (case-insensitive)
  const aPlat = (a.platform || '').toLowerCase();
  const bPlat = (b.platform || '').toLowerCase();
  if (aPlat !== 'android' || bPlat !== 'android') return false;

  // Distinct simulated test VMs must never be deduplicated
  if (a.id?.startsWith('vm-') && b.id?.startsWith('vm-') && a.id !== b.id) {
    return false;
  }

  // 1. Direct ID match
  if (a.id && b.id && a.id === b.id) return true;

  // Distinct physical USB devices with distinct hardware serial numbers must NEVER be deduplicated
  const aSerial = a.id?.startsWith('android-usb-') ? a.id.slice(12) : '';
  const bSerial = b.id?.startsWith('android-usb-') ? b.id.slice(12) : '';
  if (aSerial && bSerial && aSerial !== bSerial) {
    return false;
  }

  const aIsLoopback = !a.ip || a.ip === 'localhost' || a.ip === '127.0.0.1';
  const bIsLoopback = !b.ip || b.ip === 'localhost' || b.ip === '127.0.0.1';

  // Distinct LAN IP addresses are always distinct physical devices on Wi-Fi (e.g. 2 phones on same Wi-Fi)
  if (!aIsLoopback && !bIsLoopback && a.ip && b.ip && a.ip !== b.ip) {
    return false;
  }

  // 2. Exact IP match with same port or missing port
  if (a.ip && b.ip && a.ip === b.ip && (!a.rpcPort || !b.rpcPort || a.rpcPort === b.rpcPort)) return true;

  // 3. Normalized label / model similarity (strip transport/vendor tags like "(USB)", "samsung", "(Android)")
  const normalizeModelToken = (raw?: string) =>
    (raw || '')
      .toLowerCase()
      .replace(/\((usb|wi-?fi|android|adb|lan|p2p|tunnel|rpc)\)/gi, ' ')
      .replace(/\b(usb|wifi|wi-fi|android|samsung|xiaomi|google|oneplus|motorola|realme|oppo|vivo|redmi|poco)\b/gi, ' ')
      .replace(/[^a-z0-9]/g, '');

  const normA = normalizeModelToken(a.label || a.model || a.id);
  const normB = normalizeModelToken(b.label || b.model || b.id);

  // If two loopback workers have completely different model names, they are distinct physical devices
  if (aIsLoopback && bIsLoopback && a.rpcPort && b.rpcPort && a.rpcPort !== b.rpcPort) {
    if (normA && normB && normA !== normB && !normA.includes(normB) && !normB.includes(normA)) {
      return false;
    }
  }

  if (normA && normB && normA.length >= 3 && normB.length >= 3) {
    if (normA === normB || normA.includes(normB) || normB.includes(normA)) {
      return true;
    }
  }

  // 4. Fallback for loopback workers where label is missing but neither is a distinct VM
  if (aIsLoopback && bIsLoopback && (!a.label || !b.label)) {
    if (!a.id?.startsWith('vm-') && !b.id?.startsWith('vm-')) {
      return true;
    }
  }

  return false;
}

export function buildStarClusterNodes(
  telemetry: DeviceTelemetryState,
  mode: ClusterMode,
  simulatedTempOffsetC = 0,
  tuningConfig?: BackendTuningConfig,
  liveHardware?: LiveHardwareProbe
): StarClusterNode[] {
  const ua = typeof navigator !== 'undefined' ? navigator.userAgent : '';
  const isWindows =
    liveHardware?.platform === 'windows' ||
    (typeof process !== 'undefined' && process.platform === 'win32') ||
    /windows/i.test(ua);

  const localOsType = isWindows ? 'windows' : 'linux';

  const masterHostNode: StarClusterNode = {
    nodeId: 'master-host',
    label: liveHardware?.hostname
      ? `${liveHardware.hostname} (Master)`
      : liveHardware?.osLabel
        ? `${liveHardware.osLabel} Master`
        : isWindows
          ? 'Windows Master Host'
          : 'Linux Master Host',
    role: 'Master',
    platform: 'Desktop',
    osType: localOsType,
    ip: liveHardware?.hostIp ?? '127.0.0.1',
    rpcPort: 50052,
    backendDriver: liveHardware?.gpuName
      ? liveHardware.gpuName
      : isWindows
        ? tuningConfig?.windowsAccelerator ?? 'CPU AVX2'
        : tuningConfig?.linuxAccelerator ?? 'CPU OpenBLAS',
    linkType: 'Local',
    totalRamMb: liveHardware?.totalRamMb ?? telemetry.totalRamMb ?? 16384,
    availableRamMb: liveHardware?.availableRamMb ?? telemetry.availableRamMb ?? 10240,
    vramFreeMb: liveHardware?.vramMb ?? 0,
    vramTotalMb: liveHardware?.vramMb ?? 0,
    memBwGbps: (liveHardware?.vramMb ?? 0) > 0 ? 220.0 : 52.0,
    computeTflops: (liveHardware?.vramMb ?? 0) > 0 ? 14.5 : 3.2,
    physicalCores: liveHardware?.bigCores ?? liveHardware?.cores ?? 8,
    rttMs: 0.2,
    pktLossPct: 0,
    bandwidthMbps: 10000,
    tempC: Math.max(30, (liveHardware?.gpuTempC || liveHardware?.cpuTempC || 46) + simulatedTempOffsetC),
    cpuUsagePct: liveHardware?.cpuUsagePct ?? 14,
    gpuUsagePct: liveHardware?.gpuUsagePct ?? ((liveHardware?.vramMb ?? 0) > 0 ? 8 : 0),
    handshakeVerified: true,
    heartbeatAgeS: 0,
    isConnected: true,
  };

  if (mode === 'LOCAL_DEVICE') {
    return [masterHostNode];
  }

  // Strictly Live-Only Verified Workers: only include workers with verified handshake + live heartbeat.
  if (mode === 'LIVE_CLUSTER') {
    const rawDevices = (liveHardware?.connectedDevices ?? [])
      .filter((dev) => Boolean(dev.isOnline && dev.isWorkerRunning && dev.handshakeVerified !== false));
    const dedupedDevices: ConnectedDeviceInfo[] = [];
    for (const dev of rawDevices) {
      const isDup = dedupedDevices.some((existing) =>
        isSameAndroidWorker(existing, dev) || (existing.ip === dev.ip && existing.rpcPort === dev.rpcPort)
      );
      if (!isDup) dedupedDevices.push(dev);
    }
    const verifiedWorkers: StarClusterNode[] = dedupedDevices.map((dev) => {
        const osType: StarClusterNode['osType'] =
          dev.platform === 'Android'
            ? 'android'
            : dev.platform === 'Windows'
              ? 'windows'
              : dev.platform === 'Edge ARM'
                ? 'edge-arm'
                : dev.platform === 'WebGPU'
                  ? 'webgpu'
                  : 'linux';
        const lowT = dev.transport.toLowerCase();
        const linkType: StarClusterNode['linkType'] =
          dev.platform === 'WebGPU' || lowT.includes('webgpu')
            ? 'WebGPU Browser'
            : lowT.includes('p2p') || lowT.includes('direct')
              ? 'Wi-Fi Direct P2P'
              : lowT.includes('rndis')
                ? 'USB RNDIS'
                : lowT.includes('usb')
                  ? 'USB-C Tunnel'
                  : lowT.includes('eth')
                    ? 'Ethernet 2.5G'
                    : 'Wi-Fi LAN';

        return {
          nodeId: dev.id,
          label: dev.model,
          role: 'Worker',
          platform:
            dev.platform === 'Android'
              ? 'Android'
              : dev.platform === 'Edge ARM'
                ? 'Edge ARM'
                : dev.platform === 'WebGPU'
                  ? 'WebGPU'
                  : 'Desktop',
          osType,
          ip: dev.ip || (linkType === 'USB-C Tunnel' ? '127.0.0.1' : '192.168.1.20'),
          rpcPort: dev.rpcPort || 50052,
          backendDriver:
            dev.activeBackend?.trim()
              ? dev.activeBackend.trim()
              : dev.platform === 'Android'
                ? dev.vulkanSupported === true
                  ? 'Vulkan 1.3 GPU'
                  : dev.vulkanSupported === false
                    ? 'ARM NEON CPU'
                    : 'ARM NEON / Vulkan'
                : dev.platform === 'WebGPU'
                  ? 'WebGPU WGSL Compute'
                  : dev.vramMb && dev.vramMb > 0
                    ? 'CUDA / Vulkan'
                    : 'CPU OpenBLAS',
          linkType,
          safeRamMb: dev.safeCapMb,
          totalRamMb: dev.totalRamMb ?? dev.safeCapMb * 2,
          availableRamMb: dev.availableRamMb ?? dev.safeCapMb,
          vramFreeMb: dev.vramMb ?? 0,
          vramTotalMb: dev.vramMb ?? 0,
          memBwGbps:
            dev.vramMb && dev.vramMb > 0
              ? 180.0
              : dev.platform === 'WebGPU'
                ? 96.0
                : dev.platform === 'Android'
                  ? 28.0
                  : 42.0,
          computeTflops:
            dev.computeTflops ??
            (dev.platform === 'Android' ? 1.8 : dev.platform === 'WebGPU' ? 3.6 : 4.2),
          physicalCores: dev.bigCores ?? 4,
          rttMs:
            dev.rttMs ??
            (linkType === 'USB-C Tunnel'
              ? 0.9
              : linkType === 'Wi-Fi Direct P2P'
                ? 3.5
                : linkType === 'WebGPU Browser'
                  ? 8.5
                  : 4.5),
          pktLossPct: dev.pktLossPct ?? 0,
          bandwidthMbps:
            dev.bandwidthMbps ??
            (linkType === 'USB-C Tunnel' ? 480 : linkType === 'Wi-Fi Direct P2P' ? 866 : 240),
          tempC: Math.max(25, (dev.tempC ?? 34.0) + simulatedTempOffsetC),
          cpuUsagePct: dev.cpuUsagePct ?? 12,
          gpuUsagePct: dev.gpuUsagePct ?? 0,
          handshakeVerified: true,
          rpcNativeReady: dev.rpcNativeReady,
          heartbeatAgeS: dev.lastHeartbeatMs
            ? Math.max(0, Math.round((Date.now() - dev.lastHeartbeatMs) / 1000))
            : 0,
          isConnected: true,
          statusNote:
            dev.platform === 'WebGPU'
              ? `WebGPU Browser Worker · ${dev.safeCapMb} MB VRAM shard`
              : `Verified RPC v9 · ${dev.safeCapMb} MB safe cap`,
        };
      });

    return [masterHostNode, ...verifiedWorkers];
  }

  // Isolated Dry-Run Preview topology (never mixed into LIVE_CLUSTER).
  return [
    masterHostNode,
    {
      nodeId: 'dryrun-linux-worker',
      label: 'Linux Workstation (Dry-Run)',
      role: 'Worker',
      platform: 'Desktop',
      osType: 'linux',
      ip: '192.168.1.18',
      rpcPort: 50052,
      backendDriver: tuningConfig?.linuxAccelerator ?? 'CUDA 12.6',
      linkType: 'Ethernet 2.5G',
      totalRamMb: 32768,
      availableRamMb: 21500,
      vramFreeMb: 8192,
      vramTotalMb: 8192,
      memBwGbps: 185.0,
      computeTflops: 18.6,
      physicalCores: 12,
      rttMs: 0.6,
      pktLossPct: 0,
      bandwidthMbps: 2500,
      tempC: Math.max(44, 56.0 + simulatedTempOffsetC),
      cpuUsagePct: 24,
      gpuUsagePct: 38,
      handshakeVerified: true,
      heartbeatAgeS: 1,
      isConnected: true,
    },
    {
      nodeId: 'dryrun-android-usb',
      label: 'Android Worker (USB-C Dry-Run)',
      role: 'Worker',
      platform: 'Android',
      osType: 'android',
      ip: '127.0.0.1',
      rpcPort: 50052,
      backendDriver: 'ARMv8.2 DotProd',
      linkType: 'USB-C Tunnel',
      totalRamMb: 8192,
      availableRamMb: 5400,
      vramFreeMb: 0,
      vramTotalMb: 0,
      memBwGbps: 36.0,
      computeTflops: 2.3,
      physicalCores: 4,
      rttMs: 0.9,
      pktLossPct: 0,
      bandwidthMbps: 480,
      tempC: Math.max(30, 35.5 + simulatedTempOffsetC),
      cpuUsagePct: 18,
      gpuUsagePct: 0,
      handshakeVerified: true,
      heartbeatAgeS: 2,
      isConnected: true,
    },
  ];
}

/**
 * Data-driven non-uniform layer & memory planner mirroring `silica-core/src/planner.rs`:
 * - Hard Zero-OOM invariant: `allocatedMb <= safeRamMb + safeVramMb` on every node.
 * - Strict 50% Android physical RAM cap.
 * - Normalized cap-bounded `--tensor-split` summing to 100.0.
 * - Auto-prunes slow/lossy Wi-Fi (>40ms RTT or >1.5% loss) & Edge ARM SBCs when Master+USB fits.
 * - Smart `-lm none` ONLY when `totalSafePoolMb >= neededMb * 1.15`.
 * - Automatic `-nkvo` on <= 4 GB GPUs at 32K–131K context.
 */
export function planStarCluster(
  rawNodes: StarClusterNode[],
  model: GgufModelPreset,
  limits: ThermalLimits = DEFAULT_THERMAL_LIMITS,
  tuningConfig?: BackendTuningConfig,
  learned?: LearnedEmaProfile | null
): StarClusterPlan {
  const effectiveConfig = tuningConfig ?? createDefaultBackendTuningConfig(model);
  const headDim =
    model.embeddingLength && model.headCount
      ? Math.max(64, model.embeddingLength / model.headCount)
      : 128;

  const totalKvCacheMb = estimateKvCacheMb(
    model.layers,
    effectiveConfig.contextLength,
    effectiveConfig.kvCacheQuant,
    model.totalParamsB,
    model.headCountKv,
    headDim
  );

  const nonUniform =
    model.perLayerProfiles && model.perLayerProfiles.length === model.layers
      ? {
          masterPinnedOverheadMb: model.masterPinnedOverheadMb ?? Math.max(96, Math.round(model.sizeMb * 0.085)),
          perLayerProfiles: model.perLayerProfiles,
        }
      : buildNonUniformLayerProfiles(
          model.layers,
          model.sizeMb,
          model.architecture,
          effectiveConfig.contextLength,
          effectiveConfig.kvCacheQuant,
          model.headCount ?? 32,
          model.headCountKv ?? 8,
          model.embeddingLength ?? 4096
        );

  const effectiveMmproj = effectiveConfig.mmprojPath?.trim() || model.mmprojPath || null;
  const masterOverheadMb = nonUniform.masterPinnedOverheadMb + (effectiveMmproj ? model.mmprojSizeMb ?? 512 : 0);

  const masterNodeRaw = rawNodes.find((n) => n.role === 'Master') ?? rawNodes[0];
  const masterVramTotal = masterNodeRaw?.vramTotalMb ?? masterNodeRaw?.vramFreeMb ?? 0;

  const isMoeExpertOffload = Boolean(effectiveConfig.moeCpuOffload && model.architecture === 'MoE');
  const isTernaryArch = model.architecture === 'Ternary';
  const isNativeTernary = isNativeTernaryQuant(model.quant);

  const isIMatrix = isImportanceMatrixQuant(model.quant);
  const masterIsLegacyGpu = isLegacyDesktopGpuName(masterNodeRaw?.backendDriver, masterVramTotal);

  // When KV cache is quantized (e.g. q8_0 / q4_0) and fits cleanly inside GPU VRAM alongside Attention
  // tensors (<= 25% of VRAM or <= 768 MB), keeping KV on GPU yields ~50-65% faster tok/s (15.3 vs 9.2 tok/s
  // measured on 4 GB RTX 3050) without spilling to WDDM Shared Memory. Only force -nkvo for unquantized f16
  // KV caches, native TQ1/TQ2 without FlashAttn on <= 4 GB GPUs, or huge contexts (>= 8192) on <= 4 GB GPUs.
  const kvNeedsCpuOffload =
    masterVramTotal > 0 &&
    (masterVramTotal <= 4300 || masterIsLegacyGpu) &&
    (effectiveConfig.kvCacheQuant === 'f16' ||
      effectiveConfig.contextLength >= 8192 ||
      (isNativeTernary && totalKvCacheMb > 384) ||
      totalKvCacheMb > Math.max(512, masterVramTotal * 0.25));

  const autoNkvo =
    effectiveConfig.noKvOffload !== null && effectiveConfig.noKvOffload !== undefined
      ? effectiveConfig.noKvOffload
      : kvNeedsCpuOffload || Boolean(learned?.learnedKvOffload && (learned?.oomEvents ?? 0) > 0);

  // Count 2.4 GHz Wi-Fi nodes to model half-duplex CSMA/CA airtime contention (1 + 0.35 * (N_24 - 1))
  const wifi24ConnectedCount = rawNodes.filter(
    (n) => n.isConnected && n.linkType === 'Wi-Fi 2.4GHz'
  ).length;
  const wifi24CollisionMultiplier =
    wifi24ConnectedCount > 1 ? Number((1 + 0.35 * (wifi24ConnectedCount - 1)).toFixed(2)) : 1.0;

  const evaluated: PlannedStarNode[] = rawNodes.map((n) => {
    const accelProfile =
      n.accelerationProfile ??
      classifyNodeAccelerationProfile({
        platform: n.platform,
        osType: n.osType,
        backendDriver: n.backendDriver,
        vramTotalMb: n.vramTotalMb,
        vramFreeMb: n.vramFreeMb,
        vulkanSupported: n.vulkanSupported,
      });

    const tierCapPct =
      n.totalRamMb <= 2048 ? 40 : n.totalRamMb <= 3072 ? 42 : n.totalRamMb <= 4300 ? 45 : 50;
    const strictAndroidCap = computeAndroidSafeCap(
      n.totalRamMb,
      n.availableRamMb,
      tierCapPct,
      n.totalRamMb <= 2048 ? 256 : 512
    );
    const safeRamMb =
      n.platform === 'Android'
        ? n.safeRamMb && n.safeRamMb > 256
          ? Math.min(n.safeRamMb, strictAndroidCap)
          : strictAndroidCap
        : n.platform === 'WebGPU'
          ? Math.max(256, Math.min(8192, n.safeRamMb ?? Math.floor(n.availableRamMb * 0.75)))
          : computeDesktopSafeCap(n.availableRamMb, n.platform === 'Edge ARM' ? 512 : 1024);
    const safeVramMb = computeVramSafeCap(
      n.vramFreeMb,
      n.osType === 'windows',
      accelProfile.isLegacyGpu
    );
    const effectiveRttMs =
      n.linkType === 'Wi-Fi 2.4GHz'
        ? Number((n.rttMs * wifi24CollisionMultiplier).toFixed(1))
        : n.rttMs;
    const nodeWithRtt: StarClusterNode = {
      ...n,
      rttMs: effectiveRttMs,
      accelerationProfile: accelProfile,
    };
    const thermalStatus = evaluateNodeThermal(nodeWithRtt, limits);
    const baseCap = safeRamMb + safeVramMb;
    const effScale =
      n.role === 'Master' && thermalStatus.capacityScale === 0 ? 0.5 : thermalStatus.capacityScale;
    const effectiveCapMb = n.isConnected ? Math.floor(baseCap * effScale) : 0;
    const emaMult = learned?.nodeEfficiency?.[n.nodeId] ?? 1.0;
    const score = effectiveCapMb > 0 ? scoreClusterNode(nodeWithRtt, emaMult) : 0;

    return {
      ...nodeWithRtt,
      safeRamMb,
      safeVramMb,
      effectiveCapMb,
      score,
      thermalStatus,
      allocatedMb: 0,
      allocatedLayers: 0,
      layerStart: 0,
      layerEnd: -1,
      activeParamsB: 0,
      totalParamsB: 0,
      kvCacheMb: 0,
      estimatedTokPerSec: 0,
      nglLayers: 0,
      tuningFlags: [],
      sharePct: 0,
      pruned: false,
      pruneReason: null,
      negotiatedProtocol:
        n.negotiatedProtocol ?? (n.osType === 'webgpu' ? 'webgpu' : 'v11_hmac'),
      rpcNativeReady: n.rpcNativeReady ?? true,
      transportPriorityRank: n.transportPriorityRank ?? getTransportPriorityRank(n.linkType),
      storageTotalMb: n.storageTotalMb ?? 0,
      storageFreeMb: n.storageFreeMb ?? 0,
      heartbeatAgeS: n.heartbeatAgeS ?? 0,
      bandwidthMeasured: n.bandwidthMeasured ?? (n.role === 'Master'),
      statusNote: !n.isConnected
        ? n.statusNote || 'Offline'
        : thermalStatus.state === 'EMERGENCY_OFFLOAD'
          ? thermalStatus.reason
          : `${effectiveCapMb.toLocaleString()} MB safe cap`,
    };
  });

  // Sort Master first, then order workers monotonically by transport priority tier and score
  // so contiguous layer ranges minimize slow wireless boundary handoffs.
  evaluated.sort((a, b) => {
    if (a.role === 'Master') return -1;
    if (b.role === 'Master') return 1;
    const rankDiff = getTransportPriorityRank(a.linkType) - getTransportPriorityRank(b.linkType);
    if (rankDiff !== 0 && Math.abs(a.score - b.score) < 25) {
      return rankDiff;
    }
    return b.score - a.score;
  });

  const imatrixScratchMb = isIMatrix && model.totalParamsB >= 50 ? Math.round(model.sizeMb * 0.04) : 0;
  const rawLazyEngramMb = Math.max(0, model.lazyEngramMb ?? 0);
  const lazyModeEffective =
    effectiveConfig.lazyMode ?? (rawLazyEngramMb > 0 ? 'on' : undefined);
  const lazyStreamingRequested =
    rawLazyEngramMb > 0 &&
    (lazyModeEffective === 'on' || lazyModeEffective === 'auto') &&
    (lazyModeEffective !== 'auto' || rawLazyEngramMb > 4096);
  // `--lazy-mode on/auto` requires mmap; an explicit forceNoMmap keeps engram resident.
  const lazyEngramStreamed =
    lazyStreamingRequested &&
    effectiveConfig.forceNoMmap !== true;
  const residentModelSizeMb =
    lazyEngramStreamed && !model.lazyEngramExternal
      ? Math.max(64, model.sizeMb - rawLazyEngramMb)
      : model.sizeMb;
  const neededMb = Math.round(
    residentModelSizeMb +
      imatrixScratchMb +
      totalKvCacheMb +
      (effectiveMmproj ? model.mmprojSizeMb ?? 512 : 0)
  );

  const manualParts = (effectiveConfig.manualTensorSplit ?? '')
    .split(',')
    .map((s) => Number(s.trim()))
    .filter((v) => Number.isFinite(v) && v > 0);
  const hasManualSplit = manualParts.length > 1;

  // Evaluate wired fast-tier pool (Master + Thunderbolt + Ethernet + USB-C)
  const fastTierPoolMb = evaluated
    .filter(
      (n) =>
        n.effectiveCapMb > 0 &&
        (n.role === 'Master' ||
          n.linkType === 'Thunderbolt 4 / USB4' ||
          n.linkType === 'Ethernet 10G' ||
          n.linkType === 'Ethernet 2.5G' ||
          n.linkType === 'Ethernet 1G Switch' ||
          n.linkType === 'USB-C 3.2 SuperSpeed' ||
          n.linkType === 'USB-C Tunnel' ||
          n.linkType === 'USB RNDIS')
    )
    .reduce((acc, n) => acc + n.effectiveCapMb, 0);
  const fastTierFits = fastTierPoolMb >= neededMb * 1.05;

  // Evaluate wired + 5 GHz Wi-Fi pool to determine whether 2.4 GHz Rescue Nodes are required
  const wiredAnd5GhzPoolMb = evaluated
    .filter(
      (n) =>
        n.effectiveCapMb > 0 &&
        !n.linkType.includes('2.4GHz') &&
        n.thermalStatus.state !== 'EMERGENCY_OFFLOAD' &&
        n.rpcNativeReady !== false
    )
    .reduce((acc, n) => acc + n.effectiveCapMb, 0);
  const needs24GhzRescue = wiredAnd5GhzPoolMb < neededMb;
  let wifi24GhzRescueActive = false;

  const active: PlannedStarNode[] = [];
  for (const node of evaluated) {
    if (node.role !== 'Master') {
      if (node.rpcNativeReady === false) {
        node.pruned = true;
        node.pruneReason =
          'Handshake-only listener (install native llama.cpp rpc-server -c to offload layers)';
        node.statusNote = node.pruneReason;
        continue;
      }
      if (node.effectiveCapMb < 256 || node.thermalStatus.state === 'EMERGENCY_OFFLOAD') {
        node.pruned = true;
        node.pruneReason =
          node.thermalStatus.state === 'EMERGENCY_OFFLOAD'
            ? node.thermalStatus.reason
            : 'Insufficient safe RAM cap (<256 MB)';
        node.statusNote = node.pruneReason;
        continue;
      }
      if (!hasManualSplit && node.linkType.includes('2.4GHz') && !needs24GhzRescue) {
        node.pruned = true;
        node.pruneReason = `Standby 2.4 GHz Rescue Node (Wired + 5 GHz pool fits model without 2.4 GHz airtime contention · ${node.rttMs.toFixed(1)}ms)`;
        node.statusNote = node.pruneReason;
        continue;
      }
      if (
        !hasManualSplit &&
        fastTierFits &&
        (node.platform === 'Edge ARM' ||
          ((node.linkType === 'Wi-Fi LAN' || node.linkType === 'Wi-Fi 5GHz' || node.linkType.includes('2.4GHz')) &&
            (node.rttMs > 200 || node.pktLossPct > 1.5)))
      ) {
        node.pruned = true;
        node.pruneReason = `Pruned slow/lossy link (p95 ${node.rttMs.toFixed(1)}ms, ${node.pktLossPct}% loss)`;
        node.statusNote = node.pruneReason;
        continue;
      }
      if (node.linkType.includes('2.4GHz')) {
        wifi24GhzRescueActive = true;
      }
    }
    if (node.effectiveCapMb > 0) {
      active.push(node);
    }
  }

  const totalSafePoolMb = active.reduce((acc, n) => acc + n.effectiveCapMb, 0);
  const totalVramPoolMb = active.reduce((acc, n) => acc + n.safeVramMb, 0);

  // Smart mmap switch: Pass --no-mmap ONLY when totalSafePoolMb >= neededMb * 1.15
  // AND for large models (neededMb > 10,000), require safe headroom >= 2.0x to avoid saturating host RAM.
  const useNoMmap =
    effectiveConfig.forceNoMmap !== null && effectiveConfig.forceNoMmap !== undefined
      ? effectiveConfig.forceNoMmap
      : lazyEngramStreamed
        ? false
        : neededMb > 10000
          ? totalSafePoolMb >= neededMb * 2.0
          : totalSafePoolMb >= neededMb * 1.15;

  // Reset layer allocations across all evaluated nodes
  for (const n of evaluated) {
    n.allocatedMb = 0;
    n.allocatedLayers = 0;
    n.layerStart = 0;
    n.layerEnd = -1;
    n.kvCacheMb = 0;
  }

  const totalLayers = Math.max(1, nonUniform.perLayerProfiles.length);
  const master = active.find((n) => n.role === 'Master') ?? active[0];
  const workers = active.filter((n) => n.nodeId !== master?.nodeId && !n.pruned);

  const masterOnlySafePoolMb = master?.effectiveCapMb ?? 0;
  const masterOnlyCoveragePct = Math.min(
    100,
    Math.round((masterOnlySafePoolMb / Math.max(1, neededMb)) * 100)
  );
  const masterCanHoldSolo = masterOnlySafePoolMb >= neededMb * 1.08;

  const fitContiguousLayersFrom = (
    startLayer: number,
    maxLayers: number,
    budgetMb: number
  ): { count: number; weightMb: number; kvMb: number } => {
    let count = 0;
    let weightMb = 0;
    let kvMb = 0;
    const limit = Math.min(totalLayers, startLayer + Math.max(0, maxLayers));
    for (let l = startLayer; l < limit; l++) {
      const prof = nonUniform.perLayerProfiles[l];
      if (!prof) break;
      const layerMb = prof.totalWeightMb + prof.kvCacheMb;
      if (weightMb + kvMb + layerMb > budgetMb + 1e-6) {
        break;
      }
      weightMb += prof.totalWeightMb;
      kvMb += prof.kvCacheMb;
      count++;
    }
    return { count, weightMb, kvMb };
  };

  let unassignedLayers = 0;

  if (master && workers.length === 0) {
    // Single node: assign only as many contiguous non-uniform layers as genuinely fit
    const masterHardCap = master.effectiveCapMb;
    const masterLayerBudget = Math.max(0, masterHardCap - masterOverheadMb);
    const fit = fitContiguousLayersFrom(0, totalLayers, masterLayerBudget);
    master.allocatedLayers = fit.count;
    if (fit.count > 0) {
      master.layerStart = 0;
      master.layerEnd = fit.count - 1;
      master.allocatedMb = fit.weightMb + fit.kvMb + Math.min(masterOverheadMb, masterHardCap);
      master.kvCacheMb = fit.kvMb;
    } else {
      master.layerStart = 0;
      master.layerEnd = -1;
      master.allocatedMb = 0;
      master.kvCacheMb = 0;
    }
    unassignedLayers = Math.max(0, totalLayers - fit.count);
  } else if (master && workers.length > 0) {
    // Multi-node star cluster: strictly contiguous, mutually exclusive layer partitioning
    // supporting 1..10 Android workers + Linux workers and 70B-120B overflow sharding.
    const masterPinned = Math.min(masterOverheadMb, master.effectiveCapMb);
    const mbPerLayer = (model.sizeMb + totalKvCacheMb) / totalLayers;
    const totalScore = active.reduce((acc, n) => acc + n.score, 0) || 1;
    const workerLayerMap = new Map<string, number>();
    let totalWorkerLayers = 0;

    const msum = manualParts.reduce((a, b) => a + b, 0);
    const masterSafePoolTotal = master.effectiveCapMb;
    // How many layers Master can safely hold inside its own RAM + VRAM after pinned token_embd/lm_head
    const masterMaxSafeLayers = Math.max(
      1,
      Math.floor(Math.max(0, (masterSafePoolTotal - masterPinned) * 0.92) / Math.max(1, mbPerLayer))
    );
    const isLargeOverflowModel = !masterCanHoldSolo && (model.totalParamsB >= 45 || workers.length >= 3);
    const deficitMb = Math.max(0, Math.round(neededMb - masterSafePoolTotal * 0.92));
    let remainingDeficitLayers = Math.max(
      totalLayers - masterMaxSafeLayers,
      Math.ceil(deficitMb / Math.max(1, mbPerLayer))
    );

    const workerCapLayersMap = new Map<string, number>();
    let totalWorkerCapLayers = 0;
    for (const w of workers) {
      // Reserve 160 MB on Android / 220 MB on Linux for RPC tensor scratch buffers
      const rpcScratchReserve = w.platform === 'Android' ? 160 : 220;
      const capL = Math.max(
        0,
        Math.floor(Math.max(0, w.effectiveCapMb - rpcScratchReserve) / Math.max(1, mbPerLayer))
      );
      workerCapLayersMap.set(w.nodeId, capL);
      totalWorkerCapLayers += capL;
    }

    let workerIdx = 0;
    for (const w of workers) {
      const maxCapLayers = workerCapLayersMap.get(w.nodeId) ?? 0;
      const isPassiveAndroidCpuOnly = w.platform === 'Android' && w.safeVramMb <= 0;
      const scoreShare = w.score / totalScore;
      const manualShare =
        hasManualSplit
          ? manualParts.length === workers.length + 1
            ? (manualParts[workerIdx + 1] ?? 0) / msum
            : workerIdx < manualParts.length - 1
              ? (manualParts[workerIdx + 1] ?? 0) / msum
              : manualParts.slice(1).reduce((a, b) => a + b, 0) / Math.max(1, workers.length * msum)
          : null;

      let targetLayers: number;
      if (manualShare !== null) {
        targetLayers =
          maxCapLayers >= 1
            ? Math.max(1, Math.min(maxCapLayers, Math.round(totalLayers * manualShare)))
            : 0;
      } else if (isPassiveAndroidCpuOnly && masterCanHoldSolo && isMoeExpertOffload) {
        const isUsb =
          w.linkType === 'USB-C Tunnel' ||
          w.linkType === 'USB RNDIS' ||
          w.linkType === 'USB-C 3.2 SuperSpeed';
        const fastLink = isUsb || (w.rttMs <= 60 && w.pktLossPct < 1.5);
        targetLayers = fastLink && maxCapLayers >= 1 ? 1 : 0;
        w.statusNote =
          targetLayers > 0
            ? 'Active Shard (1L balanced MoE edge compute)'
            : 'Standby (Master fits MoE · slow Wi-Fi link)';
      } else if (isLargeOverflowModel && totalWorkerCapLayers > 0) {
        // 70B–120B Capacity-Proportional Overflow Sharding across 1..10 Android + Linux workers:
        // Distribute the overflow layers (totalLayers - masterMaxSafeLayers, up to 92% of the model)
        // proportionally to each worker's safe memory capacity and link speed.
        const minOverflowTarget = Math.max(
          Math.floor(totalLayers * 0.55),
          totalLayers - masterMaxSafeLayers
        );
        const capShare = maxCapLayers / Math.max(1, totalWorkerCapLayers);
        const rawOverflowShare = Math.round(minOverflowTarget * capShare);
        const minHopLayers = maxCapLayers >= 2 ? 2 : maxCapLayers;
        targetLayers = Math.max(minHopLayers, Math.min(maxCapLayers, rawOverflowShare));
        if (w.linkType.includes('2.4GHz') && targetLayers > 0) {
          w.statusNote = `2.4 GHz Rescue Shard (${targetLayers}L pooled for ${model.totalParamsB}B fit · ubatch=64)`;
        } else if (w.accelerationProfile?.fallbackActive && targetLayers > 0) {
          w.statusNote = `Fallback Shard (${targetLayers}L · ${w.accelerationProfile.tierBadge})`;
        } else if (targetLayers > 0) {
          w.statusNote = `Active Overflow Shard (${targetLayers}L · ${w.linkType})`;
        }
      } else {
        const isUsbOrWired =
          w.linkType === 'Thunderbolt 4 / USB4' ||
          w.linkType === 'Ethernet 10G' ||
          w.linkType === 'Ethernet 2.5G' ||
          w.linkType === 'Ethernet 1G Switch' ||
          w.linkType === 'USB-C 3.2 SuperSpeed' ||
          w.linkType === 'USB-C Tunnel' ||
          w.linkType === 'USB RNDIS';
        const fastLink = isUsbOrWired || (w.rttMs <= 60 && w.pktLossPct < 1.5);
        const thermalScale = w.thermalStatus.capacityScale;
        const baseUtilFraction = isPassiveAndroidCpuOnly
          ? isUsbOrWired
            ? 0.55
            : fastLink
              ? 0.42
              : 0.24
          : fastLink
            ? 0.72
            : 0.45;
        const utilFraction = baseUtilFraction * thermalScale;
        const minActiveLayers = isPassiveAndroidCpuOnly
          ? fastLink && thermalScale >= 0.9 && maxCapLayers >= 3
            ? 3
            : 1
          : 2;
        const capDrivenTarget = Math.max(minActiveLayers, Math.floor(maxCapLayers * utilFraction));
        const maxSharePct = isPassiveAndroidCpuOnly ? 0.35 : 0.45;
        const maxAutoShareLayers = Math.max(
          minActiveLayers,
          Math.ceil(totalLayers * maxSharePct * thermalScale)
        );
        const scoreDriven = Math.max(1, Math.round(totalLayers * scoreShare));
        const desired = Math.min(
          maxAutoShareLayers,
          Math.max(scoreDriven, Math.min(maxCapLayers, capDrivenTarget))
        );
        if (isPassiveAndroidCpuOnly && !masterCanHoldSolo && remainingDeficitLayers > 0) {
          targetLayers = Math.max(minActiveLayers, Math.min(desired, remainingDeficitLayers));
          remainingDeficitLayers = Math.max(0, remainingDeficitLayers - targetLayers);
        } else {
          targetLayers = desired;
        }
        if (isPassiveAndroidCpuOnly && targetLayers > 0) {
          w.statusNote =
            thermalScale < 1.0
              ? `Thermal-Scaled Shard (${targetLayers}L · ${w.tempC.toFixed(1)}°C)`
              : `Active Shard (${targetLayers}L thermal-guarded compute)`;
        }
      }

      const allocated = Math.max(0, Math.min(maxCapLayers, targetLayers));
      workerLayerMap.set(w.nodeId, allocated);
      totalWorkerLayers += allocated;
      workerIdx++;
    }

    // Second pass for 70B-120B overflow: if Master still exceeds masterMaxSafeLayers and workers have spare capacity,
    // top up workers in transport-priority order until Master fits its safe cap or workers hit 100% of safe cap.
    if (isLargeOverflowModel && totalLayers - totalWorkerLayers > masterMaxSafeLayers) {
      let masterExcess = totalLayers - totalWorkerLayers - masterMaxSafeLayers;
      for (const w of workers) {
        if (masterExcess <= 0) break;
        const cur = workerLayerMap.get(w.nodeId) ?? 0;
        const maxCap = workerCapLayersMap.get(w.nodeId) ?? 0;
        const room = Math.max(0, maxCap - cur);
        if (room > 0) {
          const add = Math.min(room, masterExcess);
          workerLayerMap.set(w.nodeId, cur + add);
          totalWorkerLayers += add;
          masterExcess -= add;
        }
      }
    }

    // Master must retain at least layer 0 + embedding
    if (totalWorkerLayers >= totalLayers) {
      const allowedWorkerLayers = totalLayers - 1;
      let excess = totalWorkerLayers - allowedWorkerLayers;
      for (const w of [...workers].reverse()) {
        const cur = workerLayerMap.get(w.nodeId) ?? 0;
        const deduct = Math.min(cur, excess);
        workerLayerMap.set(w.nodeId, cur - deduct);
        excess -= deduct;
        if (excess <= 0) break;
      }
      totalWorkerLayers = allowedWorkerLayers;
    }

    const plannedMasterLayers = totalLayers - totalWorkerLayers;

    // Lay out strictly contiguous non-overlapping spans bounded by each node's real
    // non-uniform per-layer memory budget (never silently clamping overflowing layers).
    const orderedNodes = [master, ...workers];
    const desiredCounts = new Map<string, number>();
    desiredCounts.set(master.nodeId, plannedMasterLayers);
    for (const w of workers) {
      desiredCounts.set(w.nodeId, workerLayerMap.get(w.nodeId) ?? 0);
    }

    const packContiguous = (counts: Map<string, number>): number => {
      let cursor = 0;
      for (const n of orderedNodes) {
        const pinned = n.nodeId === master.nodeId ? masterPinned : 0;
        const budget = Math.max(0, n.effectiveCapMb - pinned);
        const want = Math.max(0, Math.min(counts.get(n.nodeId) ?? 0, totalLayers - cursor));
        const fit = want > 0 ? fitContiguousLayersFrom(cursor, want, budget) : { count: 0, weightMb: 0, kvMb: 0 };
        n.allocatedLayers = fit.count;
        if (fit.count > 0) {
          n.layerStart = cursor;
          n.layerEnd = cursor + fit.count - 1;
          n.allocatedMb = fit.weightMb + fit.kvMb + pinned;
          n.kvCacheMb = fit.kvMb;
          cursor += fit.count;
        } else {
          n.layerStart = 0;
          n.layerEnd = -1;
          n.allocatedMb = 0;
          n.kvCacheMb = 0;
        }
      }
      return cursor;
    };

    let cursorLayer = packContiguous(desiredCounts);

    // If any layers remain unassigned after the initial pass, try to place them ONLY on nodes
    // that have genuine remaining memory headroom, then re-pack contiguously.
    if (cursorLayer < totalLayers) {
      const topUpCounts = new Map<string, number>(
        orderedNodes.map((n) => [n.nodeId, n.allocatedLayers])
      );
      let remaining = totalLayers - cursorLayer;
      for (const n of orderedNodes) {
        if (remaining <= 0) break;
        const pinned = n.nodeId === master.nodeId ? masterPinned : 0;
        const usedMb = n.allocatedLayers > 0 ? n.allocatedMb : pinned;
        let spareMb = Math.max(0, n.effectiveCapMb - usedMb);
        let extra = 0;
        while (remaining > 0 && cursorLayer < totalLayers) {
          const prof = nonUniform.perLayerProfiles[cursorLayer];
          if (!prof) break;
          const layerMb = prof.totalWeightMb + prof.kvCacheMb;
          if (layerMb > spareMb + 1e-6) break;
          spareMb -= layerMb;
          extra++;
          cursorLayer++;
          remaining--;
        }
        if (extra > 0) {
          topUpCounts.set(n.nodeId, (topUpCounts.get(n.nodeId) ?? 0) + extra);
        }
      }
      cursorLayer = packContiguous(topUpCounts);
    }

    unassignedLayers = Math.max(0, totalLayers - cursorLayer);
  } else {
    unassignedLayers = totalLayers;
  }

  // Integer rounding (every assigned layer was verified against effectiveCapMb <= hardCap)
  for (const n of evaluated) {
    const hardCap = n.safeRamMb + n.safeVramMb;
    n.allocatedMb = Math.min(hardCap, Math.round(n.allocatedMb));
    n.kvCacheMb = Math.round(n.kvCacheMb);
  }

  // Exact cap-bounded --tensor-split summing cleanly to 100.0
  const activeWithAlloc = active.filter((n) => n.allocatedMb > 0);
  const totalAlloc = activeWithAlloc.reduce((acc, n) => acc + n.allocatedMb, 0) || 1;
  const tensorSplit: number[] = [];

  if (manualParts.length === activeWithAlloc.length && manualParts.length > 0) {
    const msum = manualParts.reduce((a, b) => a + b, 0);
    let running = 0;
    activeWithAlloc.forEach((n, idx) => {
      const pct =
        idx === activeWithAlloc.length - 1
          ? Number(Math.max(0, 100 - running).toFixed(1))
          : Number(((manualParts[idx] / msum) * 100).toFixed(1));
      running += pct;
      n.sharePct = pct;
      tensorSplit.push(pct);
    });
  } else {
    let running = 0;
    activeWithAlloc.forEach((n, idx) => {
      const pct =
        idx === activeWithAlloc.length - 1
          ? Number(Math.max(0, 100 - running).toFixed(1))
          : Number(((n.allocatedMb / totalAlloc) * 100).toFixed(1));
      running += pct;
      n.sharePct = pct;
      tensorSplit.push(pct);
    });
  }

  const mbPerLayer = model.sizeMb / Math.max(1, model.layers);
  // When sparse MoE experts (.ffn_.*_exps.) are routed to CPU, each GPU-offloaded layer only
  // places Attention + Shared-Expert tensors (~17% of block size, floor ~48 MB) into Dedicated VRAM.
  // For Ternary models, account for CUDA dequantization scratch overhead so 4 GB GPUs never spill into WDDM Shared RAM.
  const effectiveVramMbPerLayer = isMoeExpertOffload
    ? Math.max(48, mbPerLayer * 0.17)
    : isTernaryArch
      ? mbPerLayer * (isNativeTernary ? 1.18 : 1.06)
      : mbPerLayer;
  const gpuComputeScratchReserveMb = (node: PlannedStarNode): number => {
    if (node.safeVramMb <= 0) return 0;
    const mmprojRes = node.role === 'Master' && effectiveMmproj ? (model.mmprojSizeMb ?? 512) : 0;
    if (isTernaryArch) {
      const gpuKvRes = autoNkvo ? 0 : Math.min(totalKvCacheMb, 1024);
      return 480 + gpuKvRes + mmprojRes;
    }
    if (!autoNkvo) {
      return 320 + Math.min(totalKvCacheMb, 1024) + mmprojRes;
    }
    return mmprojRes;
  };
  for (const node of activeWithAlloc) {
    const layerShare = node.allocatedLayers / Math.max(1, model.layers);
    node.activeParamsB = Number((model.activeParamsB * layerShare).toFixed(2));
    node.totalParamsB = Number((model.totalParamsB * layerShare).toFixed(2));
    const usableVramMb = Math.max(0, node.safeVramMb - gpuComputeScratchReserveMb(node));
    const gpuLayerCap =
      usableVramMb > 0 ? Math.floor(usableVramMb / Math.max(1, effectiveVramMbPerLayer)) : 0;
    node.nglLayers = Math.min(node.allocatedLayers, gpuLayerCap);
    const effectiveBw = node.nglLayers > 0 ? Math.max(node.memBwGbps, 195) : node.memBwGbps;
    const nodeTok =
      (effectiveBw / Math.max(0.45, Math.max(0.5, node.activeParamsB) * 0.6)) *
      node.thermalStatus.capacityScale;
    node.estimatedTokPerSec = Number(Math.max(1.4, Math.min(180, nodeTok)).toFixed(1));

    const flags: string[] = [];
    if (node.role === 'Master' && effectiveMmproj) flags.push('--mmproj');
    if (node.osType === 'android') flags.push('<=50% Safe RAM');
    if (autoNkvo && node.role === 'Master') flags.push('-nkvo');
    if (effectiveConfig.kvUnified !== false && node.role === 'Master') flags.push('--kv-unified');
    if (effectiveConfig.moeCpuOffload && model.architecture === 'MoE') flags.push('-ot .ffn_.*_exps.=CPU');
    if (useNoMmap && node.role === 'Master') flags.push('-lm', 'none');
    node.tuningFlags = flags;
  }

  const assignedLayersTotal = active.reduce((sum, n) => sum + n.allocatedLayers, 0);
  const fitsInMemory = unassignedLayers === 0 && totalSafePoolMb >= neededMb;
  const coveragePct =
    unassignedLayers > 0
      ? Math.min(99, Math.round((assignedLayersTotal / Math.max(1, totalLayers)) * 100))
      : Math.min(100, Math.round((totalSafePoolMb / Math.max(1, neededMb)) * 100));
  const fitVerdict: FitVerdict =
    unassignedLayers > 0
      ? 'Does Not Fit'
      : useNoMmap
        ? 'Fast'
        : totalSafePoolMb >= neededMb
          ? 'Best Fit'
          : 'Streaming';
  if (unassignedLayers > 0 && master) {
    master.statusNote = `Insufficient cluster memory (${assignedLayersTotal}/${totalLayers} layers fit · ${unassignedLayers} unassigned)`;
  }

  const tierCode: ClusterTierCode =
    totalSafePoolMb >= 32000
      ? 'S'
      : totalSafePoolMb >= 16000
        ? 'A'
        : totalSafePoolMb >= 6000
          ? 'B'
          : 'C';

  const tierLabel =
    tierCode === 'S'
      ? 'Tier S · High-Capacity Cluster'
      : tierCode === 'A'
        ? 'Tier A · Multi-Node Balanced'
        : tierCode === 'B'
          ? 'Tier B · Edge Star Cluster'
          : 'Tier C · Compact Safe Pool';

  const thermalRank: Record<ThermalState, number> = {
    COOL: 0,
    WARN: 1,
    SHED_25: 2,
    EMERGENCY_OFFLOAD: 3,
  };
  const overallThermalState = evaluated.reduce<ThermalState>(
    (worst, n) =>
      thermalRank[n.thermalStatus.state] > thermalRank[worst] ? n.thermalStatus.state : worst,
    'COOL'
  );

  // Additive sequential pipeline latency physics (matches Rust planner.rs Phase 2):
  // T_tok = sum_i(Bytes_i / (BW_i * eta_i * tau_i)) + sum_remote(k_rpc * RTT_p95 + t_xfer)
  const totalBytesGb = (neededMb / 1024);
  let totalPipelineMs = 0;
  for (const n of activeWithAlloc) {
    const frac = n.allocatedLayers / Math.max(1, totalLayers);
    const nodeBytesGb = Math.max(0.005, totalBytesGb * frac);
    const hasGpu = n.nglLayers > 0 && (n.vramTotalMb ?? 0) > 0;
    const bwGbps = Math.max(4.0, hasGpu ? Math.max(n.memBwGbps, 120) : n.memBwGbps);
    const eta = hasGpu ? 0.65 : n.osType === 'android' ? 0.25 : 0.35;
    const tau = Math.max(0.15, n.thermalStatus.capacityScale || 1.0);
    const computeMs = (nodeBytesGb / (bwGbps * eta * tau)) * 1000.0;
    let netMs = 0;
    if (n.role === 'Worker') {
      const linkMbps = Math.max(10.0, n.bandwidthMbps ?? 240);
      const hiddenBytes = Math.max(4096, (model.embeddingLength ?? 4096) * 8);
      const xferMs = (hiddenBytes * 8) / (linkMbps * 1000.0);
      netMs = 3.0 * Math.max(0.1, n.rttMs) + xferMs;
    }
    totalPipelineMs += computeMs + netMs;
  }
  const additiveTok =
    activeWithAlloc.length > 0 && totalPipelineMs > 0
      ? Math.min(120.0, Math.max(0.1, 1000.0 / totalPipelineMs))
      : 0;
  const masterNode = evaluated.find((n) => n.role === 'Master') ?? master ?? evaluated[0];
  const tensorSplitCsv = tensorSplit.map((v) => v.toFixed(1)).join(',');
  const tensorSplitLabel = tensorSplit.length > 0 ? tensorSplit.map((v) => `${v.toFixed(1)}%`).join(' / ') : '0%';

  // Build exact verified stock llama.cpp v1.0.0 CLI args
  const modelArg = model.isLocal && model.localPath ? model.localPath : `./models/${model.id}.gguf`;
  const activeWorkers = activeWithAlloc.filter((n) => n.role === 'Worker');
  const workerRpcs = activeWorkers
    .map((n) => `${n.ip || '127.0.0.1'}:${n.rpcPort || 50055}`);

  // CRITICAL HARD-GUARD: Master GPU offload (-ngl) MUST NEVER exceed physical Dedicated VRAM
  // after reserving CUDA graph scratch, GPU KV cache (when !autoNkvo), and mmproj.
  // Excess layers on Master GPU force Windows WDDM to spill into Shared GPU Memory (System RAM),
  // causing catastrophic 0% GPU compute stalls, 100% RAM saturation, and SSD disk thrashing.
  const masterUsableVramMb = masterNode
    ? Math.max(0, masterNode.safeVramMb - gpuComputeScratchReserveMb(masterNode))
    : 0;
  const masterVramLayerCap =
    masterUsableVramMb > 0
      ? Math.max(1, Math.floor(masterUsableVramMb / Math.max(1, effectiveVramMbPerLayer)))
      : 0;

  const rawMasterGpuLayers =
    effectiveConfig.gpuOffloadLayers !== null && effectiveConfig.gpuOffloadLayers !== undefined
      ? Math.max(0, Math.min(model.layers, effectiveConfig.gpuOffloadLayers))
      : (masterNode?.nglLayers ?? 0);

  const masterGpuLayers = Math.min(rawMasterGpuLayers, masterVramLayerCap);
  const totalWorkerLayers = activeWorkers.reduce((acc, w) => acc + w.allocatedLayers, 0);

  // In llama.cpp, -ngl specifies the total number of offloaded layers across ALL backend devices (Master GPU + all RPC workers).
  // Any layers beyond -ngl are executed by Master CPU.
  const cliNgl = activeWorkers.length > 0 ? masterGpuLayers + totalWorkerLayers : masterGpuLayers;

  // In llama.cpp, --tensor-split follows device registration order inside `llama_prepare_model_devices`:
  // RPC backends (RPC0..RPCk) are registered BEFORE local CUDA devices (CUDA0).
  // Ordering split weights as [Worker0..k, MasterCUDA] ensures Master GPU gets its safe VRAM share and Worker gets its RAM share.
  let cliTensorSplitCsv = '';
  if (activeWorkers.length > 0 && cliNgl > 0) {
    const splitWeights =
      masterGpuLayers > 0
        ? [...activeWorkers.map((w) => w.allocatedLayers), masterGpuLayers]
        : activeWorkers.map((w) => w.allocatedLayers);
    const totalW = splitWeights.reduce((a, b) => a + b, 0) || 1;
    let running = 0;
    const pcts = splitWeights.map((w, idx) => {
      if (idx === splitWeights.length - 1) {
        return Number(Math.max(0, 100 - running).toFixed(1));
      }
      const p = Number(((w / totalW) * 100).toFixed(1));
      running += p;
      return p;
    });
    cliTensorSplitCsv = pcts.map((v) => v.toFixed(1)).join(',');
  } else if (tensorSplit.length > 1) {
    cliTensorSplitCsv = tensorSplitCsv;
  }

  // Always pass explicit physical core thread count (-t & --threads-batch) to prevent SMT oversubscription
  // and eliminate 49% CPU stall during hybrid CPU+GPU generation and prompt evaluation.
  const masterPhysCores = Math.max(2, masterNode?.physicalCores ?? 8);
  const autoThreads =
    masterNode?.osType === 'windows'
      ? Math.max(2, Math.min(masterPhysCores, 12))
      : Math.max(2, Math.min(masterPhysCores, 16));
  const effectiveThreads =
    effectiveConfig.threads && effectiveConfig.threads > 0
      ? effectiveConfig.threads
      : autoThreads;

  // Enable FlashAttention on standard GGUF quants (including Ternary Q2_0/IQ2), disabling only on native TQ1/TQ2 kernels.
  // Never pair quantized V-cache (-ctv q8_0/q4_0) with FlashAttention OFF — fallback -ctv to f16 for stock llama.cpp compatibility.
  const useFlashAttn = Boolean(
    effectiveConfig.enableFlashAttn && !isNativeTernary && masterGpuLayers > 0
  );
  const effectiveCtv = useFlashAttn ? effectiveConfig.kvCacheQuant : 'f16';

  const defaultBatch =
    isTernaryArch ||
    masterIsLegacyGpu ||
    (masterVramTotal > 0 && masterVramTotal <= 4300 && model.sizeMb >= 8000)
      ? 512
      : 1024;
  const effectiveBatch = learned?.recommendedBatch ?? effectiveConfig.batchSize ?? defaultBatch;
  const rawUbatch =
    learned?.recommendedUbatch ??
    effectiveConfig.ubatchSize ??
    (wifi24GhzRescueActive ? 64 : masterIsLegacyGpu || model.totalParamsB >= 65 ? 128 : 256);
  const effectiveUbatch = wifi24GhzRescueActive
    ? Math.min(rawUbatch, 64)
    : masterIsLegacyGpu
      ? Math.min(rawUbatch, 128)
      : rawUbatch;

  const activeAndroidCount = activeWorkers.filter((w) => w.platform === 'Android').length;
  const activeLinuxWorkerCount = activeWorkers.filter((w) => w.platform !== 'Android').length;

  // Estimate per-token activation handoff latency across the contiguous pipeline
  const activationBytesKb = Math.max(8, Math.round(((model.embeddingLength ?? 4096) * 2) / 1024));
  let totalHandoffMs = 0;
  for (const w of activeWorkers) {
    const bwMbps = Math.max(10, w.bandwidthMbps ?? 240);
    const txMs = (activationBytesKb * 8) / (bwMbps * 1000) * 1000;
    const hopMs = Number((w.rttMs * 0.55 + txMs + w.pktLossPct * 1.4).toFixed(2));
    w.handoffCount = 1;
    w.estimatedHandoffMs = hopMs;
    totalHandoffMs += hopMs;
  }

  const cliArgs: string[] = [
    '-m',
    modelArg,
    '--host',
    '127.0.0.1',
    '--port',
    '8080',
    '-c',
    String(effectiveConfig.contextLength),
    '-ctk',
    effectiveConfig.kvCacheQuant,
    '-ctv',
    effectiveCtv,
    '-ngl',
    String(cliNgl),
    '-t',
    String(effectiveThreads),
    '--threads-batch',
    String(effectiveThreads),
    '-b',
    String(effectiveBatch),
    '-ub',
    String(effectiveUbatch),
  ];
  if (effectiveMmproj) cliArgs.push('--mmproj', effectiveMmproj);
  if (effectiveConfig.enableJinja !== false) cliArgs.push('--jinja');
  if (useFlashAttn) cliArgs.push('-fa', 'on');
  if (effectiveConfig.kvUnified !== false) cliArgs.push('--kv-unified', '-np', '1');
  if (autoNkvo) cliArgs.push('-nkvo');
  if (effectiveConfig.slotSavePath?.trim()) cliArgs.push('--slot-save-path', effectiveConfig.slotSavePath.trim());
  if (effectiveConfig.contBatching !== false) cliArgs.push('--cont-batching');
  if ((effectiveConfig.cacheReuse ?? 256) > 0) cliArgs.push('--cache-reuse', String(effectiveConfig.cacheReuse ?? 256));
  if (useNoMmap) {
    cliArgs.push('-lm', 'none');
  } else if (lazyModeEffective) {
    cliArgs.push('-lm', 'mmap', '-lzm', lazyModeEffective);
  }
  // Smart MoE Placement: Only emit blanket `-ot .ffn_.*_exps.=CPU` when offloading full-model attention (`cliNgl >= model.layers`)
  // or GPU-only 0-offload fallback. When `cliNgl < model.layers`, omitting blanket `.ffn_.*_exps.=CPU` keeps full MoE layers
  // (attention + experts) intact inside CUDA0 and RPC0, eliminating ~700 cross-bus graph splits/token and putting both GPUs/workers to work.
  if (effectiveConfig.moeCpuOffload && model.architecture === 'MoE' && (cliNgl === 0 || cliNgl >= model.layers)) {
    cliArgs.push('-ot', '.ffn_.*_exps.=CPU');
    if (effectiveConfig.moeCacheMib && effectiveConfig.moeCacheMib > 0) {
      cliArgs.push('--moe-cache-mib', String(effectiveConfig.moeCacheMib));
      if (effectiveConfig.moeCacheCpuShare !== null && effectiveConfig.moeCacheCpuShare !== undefined) {
        cliArgs.push('--moe-cache-cpu-share', effectiveConfig.moeCacheCpuShare.toFixed(2));
      }
    }
  }
  if (workerRpcs.length > 0) cliArgs.push('--rpc', workerRpcs.join(','));
  if (cliTensorSplitCsv && (activeWorkers.length > 0 || tensorSplit.length > 1)) {
    cliArgs.push('--tensor-split', cliTensorSplitCsv);
  }
  if (effectiveConfig.speculativeMode === 'native_mtp' && workerRpcs.length === 0) {
    cliArgs.push('--spec-type', 'draft-mtp', '--spec-draft-n-max', String(effectiveConfig.draftMaxTokens ?? 3));
  } else if (effectiveConfig.speculativeMode === 'prompt_lookup') {
    cliArgs.push('--spec-type', 'ngram-simple', '--spec-ngram-simple-size-m', String(effectiveConfig.draftMaxTokens ?? 8));
  } else if (effectiveConfig.speculativeMode === 'external_draft' && effectiveConfig.draftModelPath?.trim()) {
    cliArgs.push('--model-draft', effectiveConfig.draftModelPath.trim());
    cliArgs.push('--spec-draft-n-max', String(effectiveConfig.draftMaxTokens ?? 8));
  }

  const computePlanHash = (input: string): string => {
    let h1 = 0x811c9dc5;
    let h2 = 0x9e3779b9;
    for (let i = 0; i < input.length; i++) {
      const code = input.charCodeAt(i);
      h1 ^= code;
      h1 = Math.imul(h1, 0x01000193);
      h2 ^= code + ((i << 5) ^ (h2 >>> 2));
      h2 = Math.imul(h2, 0x85ebca6b);
    }
    return `${(h1 >>> 0).toString(16).padStart(8, '0')}${(h2 >>> 0).toString(16).padStart(8, '0')}`;
  };

  const modelFingerprint = computePlanHash(
    [
      model.id,
      model.localPath ?? '',
      model.layers,
      Math.round(model.sizeMb),
      model.quant,
      model.architecture,
      model.vocabHash ?? '',
      effectiveMmproj ?? '',
    ].join('|')
  );
  const engineFingerprint = computePlanHash(
    [
      effectiveConfig.contextLength,
      effectiveConfig.kvCacheQuant,
      effectiveConfig.enableFlashAttn,
      effectiveConfig.moeCpuOffload,
      effectiveConfig.gpuOffloadLayers ?? 'auto',
      effectiveConfig.threads ?? effectiveThreads,
      effectiveBatch,
      effectiveUbatch,
      useNoMmap,
    ].join('|')
  );
  const topologyFingerprint = computePlanHash(
    evaluated
      .map((n) => `${n.nodeId}:${n.ip}:${n.rpcPort ?? 0}:${n.pruned ? 'P' : 'A'}:${n.layerStart}-${n.layerEnd}:${Math.round(n.effectiveCapMb)}`)
      .join(';')
  );

  const overflowMb = Math.max(0, Math.round(neededMb - totalSafePoolMb));
  const fitsSafely = unassignedLayers === 0 && totalSafePoolMb >= neededMb;
  const doesNotFitReason = fitsSafely
    ? null
    : unassignedLayers > 0
      ? `Insufficient safe cluster memory: ${unassignedLayers}/${totalLayers} layers unassigned (${overflowMb} MB deficit)`
      : `Cluster safe memory (${Math.round(totalSafePoolMb)} MB) below total requirement (${Math.round(neededMb)} MB; ${overflowMb} MB deficit)`;

  const draftPlan: StarClusterPlan = {
    tierCode,
    tierLabel,
    masterId: masterNode?.label ?? 'Local Master',
    fitVerdict,
    fitsInMemory,
    fitsSafely,
    doesNotFitReason,
    overflowMb,
    degradedFallback: false,
    degradedReason: null,
    modelFingerprint,
    engineFingerprint,
    topologyFingerprint,
    assignmentEpoch: 0,
    workerEndpoints: workerRpcs,
    invariantErrors: [],
    unassignedLayers,
    totalSafePoolMb,
    totalVramPoolMb,
    neededMb,
    kvCacheTotalMb: totalKvCacheMb,
    effectiveContext: effectiveConfig.contextLength,
    estimatedHandoffMs: Number(totalHandoffMs.toFixed(2)),
    coveragePct,
    masterOnlySafePoolMb,
    masterOnlyCoveragePct,
    masterCanFitSolo: masterCanHoldSolo,
    activeAndroidCount,
    activeLinuxWorkerCount,
    wifi24GhzRescueActive,
    recommendedUbatchSize: effectiveUbatch,
    overallThermalState,
    estimatedClusterTokPerSec: Number(additiveTok.toFixed(1)),
    lazyEngramMb: rawLazyEngramMb,
    activeParamsPerTokenB: model.activeParamsB,
    totalParamsB: model.totalParamsB,
    nodes: evaluated,
    tensorSplit,
    tensorSplitLabel,
    tensorSplitCsv,
    useNoMmap,
    mmapStreaming: !useNoMmap,
    autoNkvo,
    masterMmprojPath: effectiveMmproj,
    cliArgs,
    emaLearnedRuns: learned?.runs ?? 0,
  };
  draftPlan.invariantErrors = validatePlanInvariants(draftPlan, totalLayers);
  if (draftPlan.invariantErrors.length > 0) {
    draftPlan.fitsSafely = false;
    draftPlan.fitVerdict = 'Does Not Fit';
    draftPlan.doesNotFitReason =
      draftPlan.doesNotFitReason ?? draftPlan.invariantErrors.join('; ');
  }
  draftPlan.compatibility = validateModelNodeCompatibility(model, evaluated, effectiveConfig, draftPlan);
  return draftPlan;
}

export function validateModelNodeCompatibility(
  model: GgufModelPreset,
  nodes: StarClusterNode[],
  config: BackendTuningConfig,
  plan?: StarClusterPlan | null,
  opts?: { mmprojExists?: boolean }
): CompatibilityReport {
  const blockers: CompatibilityIssue[] = [];
  const warnings: CompatibilityIssue[] = [];

  if (!Number.isFinite(model.layers) || model.layers <= 0) {
    blockers.push({
      code: 'INVALID_LAYER_COUNT',
      severity: 'blocker',
      title: 'Invalid model layer count',
      detail: `Model "${model.name}" declares ${model.layers} layers; at least 1 transformer layer is required.`,
      nodeId: null,
    });
  }

  if (config.contextLength <= 0) {
    blockers.push({
      code: 'INVALID_CONTEXT',
      severity: 'blocker',
      title: 'Invalid context window',
      detail: `Requested context length (${config.contextLength}) must be greater than 0.`,
      nodeId: null,
    });
  }

  if (opts?.mmprojExists === false) {
    blockers.push({
      code: 'MMPROJ_NOT_FOUND',
      severity: 'blocker',
      title: 'Missing multimodal projector file',
      detail: `Configured mmproj file "${model.mmprojPath || config.mmprojPath || ''}" does not exist on disk.`,
      nodeId: 'master-host',
    });
  }

  if (model.quant.toUpperCase().startsWith('TQ') && config.enableFlashAttn) {
    blockers.push({
      code: 'TERNARY_FLASH_ATTN',
      severity: 'blocker',
      title: 'Ternary quant incompatible with FlashAttention',
      detail: `Quantization ${model.quant} cannot run with FlashAttention enabled (-fa on). Disable FlashAttention before loading.`,
      nodeId: 'master-host',
    });
  }

  const master = nodes.find((n) => n.role === 'Master') ?? nodes[0];
  const masterVramTotal = master ? (master.vramTotalMb ?? master.vramFreeMb) : 0;
  const gpuOffloadRequested = config.gpuOffloadLayers === null || config.gpuOffloadLayers === undefined || config.gpuOffloadLayers > 0;
  if (
    model.architecture === 'MoE' &&
    masterVramTotal > 0 &&
    masterVramTotal <= 4300 &&
    !config.moeCpuOffload &&
    gpuOffloadRequested &&
    (model.expertCount ?? 0) >= 32 &&
    model.sizeMb >= 9000
  ) {
    blockers.push({
      code: 'LEGACY_VULKAN_MOE_OFFLOAD',
      severity: 'blocker',
      title: '4 GB GPU requires MoE expert CPU offload',
      detail: `Large MoE (${model.sizeMb} MB, ${model.expertCount ?? 64} experts) on <=4 GB VRAM without moeCpuOffload risks Vulkan allocation failure.`,
      nodeId: master?.nodeId ?? 'master-host',
    });
  }

  if (plan?.invariantErrors && plan.invariantErrors.length > 0) {
    blockers.push({
      code: 'INVARIANT_VIOLATION',
      severity: 'blocker',
      title: 'Placement safety invariant failed',
      detail: plan.invariantErrors.join('; '),
      nodeId: null,
    });
  }

  const workers = nodes.filter((n) => n.role === 'Worker' && n.isConnected);
  for (const worker of workers) {
    if (worker.rpcNativeReady === false) {
      warnings.push({
        code: 'WORKERS_NOT_NATIVE_READY',
        severity: 'warning',
        title: 'Handshake-only worker skipped for compute',
        detail: `${worker.label} verified TCP/HMAC handshake but lacks native ggml RPC opcode support.`,
        nodeId: worker.nodeId,
      });
    }
    if (worker.bandwidthMeasured === false) {
      warnings.push({
        code: 'ESTIMATED_LINK_BANDWIDTH',
        severity: 'warning',
        title: 'Estimated link bandwidth in use',
        detail: `${worker.label} link throughput (${Math.round(worker.bandwidthMbps ?? 0)} Mbps) is estimated from transport (${worker.linkType}) rather than live BWPR echo.`,
        nodeId: worker.nodeId,
      });
    }
  }

  for (const planned of plan?.nodes ?? []) {
    if (planned.thermalStatus && planned.thermalStatus.state !== 'COOL') {
      warnings.push({
        code: 'THERMAL_THROTTLE_ACTIVE',
        severity: 'warning',
        title: 'Thermal throttling active',
        detail: `${planned.label} is in ${planned.thermalStatus.state} (${planned.tempC.toFixed(1)}°C).`,
        nodeId: planned.nodeId,
      });
    }
  }

  return {
    compatible: blockers.length === 0,
    blockers,
    warnings,
    checkedAtMs: Date.now(),
  };
}

export function validatePlanInvariants(plan: StarClusterPlan, totalLayers: number): string[] {
  const errors: string[] = [];
  const layerCount = Math.max(0, Math.round(totalLayers));
  if (layerCount === 0) {
    return ['Model must declare at least 1 layer'];
  }
  const covered = new Array<number>(layerCount).fill(0);
  const activeEndpoints = new Set<string>();

  for (const node of plan.nodes) {
    if (node.allocatedLayers <= 0) {
      continue;
    }
    if (node.pruned) {
      errors.push(`Pruned node ${node.nodeId} cannot own ${node.allocatedLayers} layers`);
    }
    if (node.role === 'Worker') {
      if (node.rpcNativeReady === false) {
        errors.push(`Worker ${node.nodeId} owns layers without native RPC readiness`);
      }
      const cap = node.safeRamMb + node.safeVramMb;
      if (node.allocatedMb > cap + 1) {
        errors.push(`Worker ${node.nodeId} exceeds safe cap (${node.allocatedMb} MB > ${cap} MB)`);
      }
      const ep = `${node.ip || '127.0.0.1'}:${node.rpcPort || 50055}`;
      if (activeEndpoints.has(ep)) {
        errors.push(`Duplicate active worker RPC endpoint ${ep}`);
      }
      activeEndpoints.add(ep);
    } else if (plan.fitsSafely) {
      const cap = node.safeRamMb + node.safeVramMb;
      if (node.allocatedMb > cap + 1) {
        errors.push(`Master ${node.nodeId} exceeds safe cap (${node.allocatedMb} MB > ${cap} MB)`);
      }
    }

    if (node.layerEnd < node.layerStart || node.layerEnd - node.layerStart + 1 !== node.allocatedLayers) {
      errors.push(
        `Non-contiguous layer span on ${node.nodeId} (${node.layerStart}..${node.layerEnd}, count=${node.allocatedLayers})`
      );
      continue;
    }
    if (node.layerStart < 0 || node.layerEnd >= layerCount) {
      errors.push(`Out-of-range layers on ${node.nodeId} (${node.layerStart}..${node.layerEnd})`);
      continue;
    }
    for (let l = node.layerStart; l <= node.layerEnd; l++) {
      covered[l] += 1;
    }
  }

  for (let l = 0; l < layerCount; l++) {
    if (covered[l] > 1) {
      errors.push(`Layer ${l} double-assigned (${covered[l]}x)`);
      break;
    }
    if ((plan.fitsSafely ?? true) && (plan.unassignedLayers ?? 0) === 0 && covered[l] === 0) {
      errors.push(`Layer ${l} unassigned while fitsSafely is true`);
      break;
    }
  }
  return errors;
}
