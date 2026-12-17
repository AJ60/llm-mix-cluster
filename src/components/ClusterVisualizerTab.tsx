import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  Cpu,
  Database,
  Gauge,
  Layers,
  Loader2,
  Network,
  Pause,
  Play,
  Radio,
  RefreshCw,
  Server,
  Sparkles,
  Wifi,
} from 'lucide-react';
import {
  appendObservedRttSample,
  DEFAULT_MAX_PING_SAMPLES,
  formatSampleAge,
  NodeRttHistory,
  summarizeLatencySamples,
  TelemetrySource,
} from '../domain/networkTelemetry';
import {
  ClusterSimulationConfig,
  ConnectedDeviceInfo,
  ConnectedWorkerInfo,
  EngineRuntimeStatus,
  GgufModelPreset,
  LiveHardwareProbe,
  MasterHardwareSummary,
  PlannedStarNode,
  StarClusterPlan,
  VmLabProcessInfo,
  VmLabVerificationReport,
} from '../types/starCluster';

interface ClusterVisualizerTabProps {
  plan: StarClusterPlan;
  activeModel: GgufModelPreset;
  connectedWorkers?: ConnectedWorkerInfo[];
  liveHardware?: LiveHardwareProbe | null;
  engineStatus?: EngineRuntimeStatus | null;
  masterHardware?: MasterHardwareSummary | null;
  simulationConfig?: ClusterSimulationConfig;
  vmLabProcesses?: VmLabProcessInfo[];
  lastVmVerificationReport?: VmLabVerificationReport | null;
  onVerifyVmLab?: () => Promise<VmLabVerificationReport | null>;
  onUpdateSimulation?: (patch: Partial<ClusterSimulationConfig>) => Promise<void>;
  onRefresh?: () => Promise<void> | void;
  onAutoBalance?: () => void;
  onStopAndFree?: () => void;
  onConnectUsb?: () => void;
  onOpenModels?: () => void;
}

type PingTransportFilter = 'all' | 'wired_usb' | 'wifi_5g' | 'wifi_24g';

type LatencyGrade = 'ULTRA_LOW' | 'LOW_LATENCY' | 'ELEVATED' | 'DEGRADED';

interface WorkerLatencyTelemetry {
  nodeId: string;
  label: string;
  osType: string;
  platform: string;
  ip: string;
  rpcPort: number;
  linkType: string;
  laneShortLabel: string;
  laneColor: string;
  isStandby: boolean;
  handshakeVerified: boolean;
  probeSource: 'live_hardware_probe' | 'worker_heartbeat' | 'topology_plan';
  telemetrySource: TelemetrySource;
  isCollecting: boolean;
  sampleCount: number;
  lastMeasuredAtMs: number | null;
  currentRttMs: number | null;
  minRttMs: number | null;
  maxRttMs: number | null;
  p50RttMs: number | null;
  p95RttMs: number | null;
  jitterMs: number | null;
  pktLossPct: number;
  bandwidthMbps: number;
  bandwidthMeasured: boolean;
  negotiatedProtocol: string;
  activationRttMs: number | null;
  samples: number[];
  grade: LatencyGrade;
  gradeLabel: string;
  allocatedLayers: number;
  layerStart: number;
  layerEnd: number;
}

const NODE_COLORS = [
  { stroke: '#10B981', fill: '#059669' },
  { stroke: '#0EA5E9', fill: '#0284C7' },
  { stroke: '#8B5CF6', fill: '#7C3AED' },
  { stroke: '#F59E0B', fill: '#D97706' },
  { stroke: '#14B8A6', fill: '#0D9488' },
  { stroke: '#38BDF8', fill: '#0369A1' },
];

function formatMem(mb: number): string {
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
  return `${Math.round(mb)} MB`;
}

function formatRttMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return '--';
  if (ms < 1) return `${ms.toFixed(2)} ms`;
  return `${ms.toFixed(1)} ms`;
}

function classifyLatencyGrade(
  rttMs: number,
  pktLossPct: number,
  isWired = false
): {
  grade: LatencyGrade;
  label: string;
} {
  if (rttMs > 14.0 || pktLossPct >= 0.5) {
    return { grade: 'DEGRADED', label: 'Contested / Rescue' };
  }
  if (rttMs > 6.0 || pktLossPct > 0.15) {
    return { grade: 'ELEVATED', label: isWired ? 'Elevated USB/Wired' : 'Elevated Wireless' };
  }
  if (rttMs <= 1.5 && pktLossPct === 0) {
    return { grade: 'ULTRA_LOW', label: 'Sub-1.5ms Wired' };
  }
  return { grade: 'LOW_LATENCY', label: 'Low-Latency Link' };
}

function classifyTransportLane(linkType: string): {
  lane: string;
  shortLabel: string;
  color: string;
  category: PingTransportFilter;
} {
  const lower = (linkType || '').toLowerCase();
  if (
    lower.includes('thunderbolt') ||
    lower.includes('10g') ||
    lower.includes('2.5g') ||
    lower.includes('1g') ||
    lower.includes('switch')
  ) {
    return {
      lane: 'Wired Switch / TB4',
      shortLabel: linkType.replace(' / USB4', '').replace(' Switch', ''),
      color: '#8B5CF6',
      category: 'wired_usb',
    };
  }
  if (lower.includes('usb')) {
    return {
      lane: 'USB-C / ADB Hub',
      shortLabel: lower.includes('3.2') ? 'USB-C 3.2' : 'USB-C ADB',
      color: '#0EA5E9',
      category: 'wired_usb',
    };
  }
  if (lower.includes('2.4')) {
    return {
      lane: '2.4 GHz Capacity Rescue',
      shortLabel: '2.4 GHz Rescue',
      color: '#F59E0B',
      category: 'wifi_24g',
    };
  }
  return {
    lane: 'Wireless 5 GHz LAN',
    shortLabel: 'Wi-Fi 5GHz',
    color: '#10B981',
    category: 'wifi_5g',
  };
}

export const ClusterVisualizerTab: React.FC<ClusterVisualizerTabProps> = ({
  plan,
  activeModel,
  connectedWorkers = [],
  liveHardware = null,
  engineStatus: _engineStatus = null,
  masterHardware = null,
  simulationConfig,
  vmLabProcesses = [],
  lastVmVerificationReport = null,
  onVerifyVmLab,
  onUpdateSimulation,
  onRefresh,
  onAutoBalance,
  onStopAndFree,
  onConnectUsb,
  onOpenModels,
}) => {
  const [expandedTensorIndex, setExpandedTensorIndex] = useState<boolean>(false);
  const [updatingSim, setUpdatingSim] = useState<boolean>(false);
  const [verifyingVms, setVerifyingVms] = useState<boolean>(false);
  const [autoPingEnabled, setAutoPingEnabled] = useState<boolean>(true);
  const [pingingNow, setPingingNow] = useState<boolean>(false);
  const [transportFilter, setTransportFilter] = useState<PingTransportFilter>('all');
  const [selectedWorkerId, setSelectedWorkerId] = useState<string | null>(null);
  const [pingHistoryByNode, setPingHistoryByNode] = useState<Record<string, NodeRttHistory>>({});
  const [lastPingEpochMs, setLastPingEpochMs] = useState<number>(() => Date.now());
  const [coordinatorFetchRttMs, setCoordinatorFetchRttMs] = useState<number | null>(null);
  const lastSampledTelemetryRef = useRef<{
    liveHardware: LiveHardwareProbe | null;
    connectedWorkers: ConnectedWorkerInfo[];
  } | null>(null);

  const plannedSpeed =
    Number.isFinite(plan.estimatedClusterTokPerSec) && plan.estimatedClusterTokPerSec > 0
      ? plan.estimatedClusterTokPerSec
      : null;

  const master = useMemo(
    () => plan.nodes.find((n) => n.role === 'Master') ?? plan.nodes[0],
    [plan.nodes]
  );
  const workers = useMemo<PlannedStarNode[]>(
    () => plan.nodes.filter((n) => n.role === 'Worker' && n.isConnected && (n.allocatedLayers ?? 0) > 0),
    [plan.nodes]
  );
  const standbyWorkers = useMemo<PlannedStarNode[]>(
    () => plan.nodes.filter((n) => n.role === 'Worker' && (!n.isConnected || (n.allocatedLayers ?? 0) === 0)),
    [plan.nodes]
  );

  const activeNodes = useMemo(() => {
    return [master, ...workers].filter(Boolean);
  }, [master, workers]);

  const topologyWorkers = useMemo(() => {
    return [...workers, ...standbyWorkers];
  }, [workers, standbyWorkers]);

  const allCardNodes = useMemo(() => {
    return [...activeNodes, ...standbyWorkers];
  }, [activeNodes, standbyWorkers]);

  const totalLayers = Math.max(1, activeModel.layers || 28);

  // Map liveHardware.connectedDevices by ID and IP:Port for fast lookup
  const hardwareDeviceLookup = useMemo(() => {
    const byId = new Map<string, ConnectedDeviceInfo>();
    const byEndpoint = new Map<string, ConnectedDeviceInfo>();
    for (const dev of liveHardware?.connectedDevices ?? []) {
      if (dev.id) byId.set(dev.id, dev);
      if (dev.ip && dev.rpcPort) {
        byEndpoint.set(`${dev.ip}:${dev.rpcPort}`, dev);
      }
    }
    return { byId, byEndpoint };
  }, [liveHardware]);

  // Record genuinely observed RTT measurements only when fresh hardware/worker telemetry arrives
  useEffect(() => {
    if (topologyWorkers.length === 0) return;
    const prevSnapshot = lastSampledTelemetryRef.current;
    const telemetryChanged =
      prevSnapshot === null ||
      prevSnapshot.liveHardware !== liveHardware ||
      prevSnapshot.connectedWorkers !== connectedWorkers;
    lastSampledTelemetryRef.current = { liveHardware, connectedWorkers };

    const nowMs = Date.now();
    const resolvedSamples = topologyWorkers.map((node) => {
      const endpointKey = `${node.ip}:${node.rpcPort ?? 50052}`;
      const hwDev =
        hardwareDeviceLookup.byId.get(node.nodeId) ??
        hardwareDeviceLookup.byEndpoint.get(endpointKey);
      const cw = connectedWorkers.find(
        (w) => w.nodeId === node.nodeId || `${w.ip}:${w.rpcPort}` === endpointKey
      );
      const hwRtt = hwDev ? Number(hwDev.rttMs) : Number.NaN;
      const cwRtt = cw ? Number(cw.rttMs) : Number.NaN;
      const planRtt = Number(node.rttMs);
      if (Number.isFinite(hwRtt) && hwRtt > 0) {
        return { nodeId: node.nodeId, rtt: hwRtt as number | null, source: 'live' as const };
      }
      if (Number.isFinite(cwRtt) && cwRtt > 0) {
        return { nodeId: node.nodeId, rtt: cwRtt as number | null, source: 'live' as const };
      }
      return {
        nodeId: node.nodeId,
        rtt: Number.isFinite(planRtt) && planRtt > 0 ? planRtt : null,
        source: 'estimated' as const,
      };
    });

    setPingHistoryByNode((prev) => {
      let next = prev;
      for (const sample of resolvedSamples) {
        if (!telemetryChanged && prev[sample.nodeId]) {
          continue;
        }
        next = appendObservedRttSample(
          next,
          sample.nodeId,
          sample.rtt,
          nowMs,
          sample.source,
          DEFAULT_MAX_PING_SAMPLES
        );
      }
      return next;
    });

    if (telemetryChanged && resolvedSamples.some((s) => s.source === 'live')) {
      setLastPingEpochMs(nowMs);
    }
  }, [topologyWorkers, hardwareDeviceLookup, connectedWorkers, liveHardware]);

  const triggerLiveHardwarePing = useCallback(async () => {
    if (!onRefresh) return;
    setPingingNow(true);
    const t0 = performance.now();
    try {
      await onRefresh();
      const elapsed = Math.max(0.2, Number((performance.now() - t0).toFixed(1)));
      setCoordinatorFetchRttMs(elapsed);
      setLastPingEpochMs(Date.now());
    } finally {
      setPingingNow(false);
    }
  }, [onRefresh]);

  // Continuous 3-second real-time hardware probe polling when autoPingEnabled is active
  useEffect(() => {
    if (!autoPingEnabled || !onRefresh) return;
    const interval = window.setInterval(() => {
      if (document.visibilityState === 'visible') {
        void triggerLiveHardwarePing();
      }
    }, 3000);
    return () => window.clearInterval(interval);
  }, [autoPingEnabled, onRefresh, triggerLiveHardwarePing]);

  // Derive per-worker round-trip latency telemetry strictly from observed probe samples or plan estimates
  const workerLatencyList: WorkerLatencyTelemetry[] = useMemo(() => {
    const embeddingDim = activeModel.embeddingLength || 4096;
    // Bidirectional FP16 activation frame bits per token step (2 bytes * embeddingDim * 8 bits)
    const activationFrameBits = embeddingDim * 2 * 8;

    return topologyWorkers.map((node) => {
      const endpointKey = `${node.ip}:${node.rpcPort ?? 50052}`;
      const hwDev =
        hardwareDeviceLookup.byId.get(node.nodeId) ??
        hardwareDeviceLookup.byEndpoint.get(endpointKey);
      const cw = connectedWorkers.find(
        (w) => w.nodeId === node.nodeId || `${w.ip}:${w.rpcPort}` === endpointKey
      );

      const probeSource: WorkerLatencyTelemetry['probeSource'] = hwDev
        ? 'live_hardware_probe'
        : cw
          ? 'worker_heartbeat'
          : 'topology_plan';
      const historyEntry = pingHistoryByNode[node.nodeId];
      const telemetrySource: TelemetrySource =
        probeSource === 'topology_plan' && !historyEntry?.samples.length ? 'estimated' : 'live';

      const linkType = hwDev?.transport || cw?.linkType || node.linkType;
      const laneInfo = classifyTransportLane(linkType);
      const fallbackBaseRtt = Number(hwDev?.rttMs ?? cw?.rttMs ?? node.rttMs ?? Number.NaN);
      const cleanFallback =
        Number.isFinite(fallbackBaseRtt) && fallbackBaseRtt > 0 ? fallbackBaseRtt : null;

      const summary = summarizeLatencySamples(
        historyEntry?.samples ?? [],
        cleanFallback,
        telemetrySource,
        historyEntry?.sampleCount
      );

      const pktLossPct = Number(hwDev?.pktLossPct ?? cw?.pktLossPct ?? node.pktLossPct ?? 0);
      const bandwidthMbps = Math.max(
        10,
        Number(hwDev?.bandwidthMbps ?? cw?.bandwidthMbps ?? node.bandwidthMbps ?? 420)
      );

      const effectiveRttForHandoff = summary.currentRttMs;
      const wireSerializationMs = (activationFrameBits / (bandwidthMbps * 1000)) * 2;
      const retransmitMultiplier = 1 + (pktLossPct / 100) * 2.5;
      const activationRttMs =
        effectiveRttForHandoff !== null
          ? Number(((effectiveRttForHandoff + wireSerializationMs) * retransmitMultiplier).toFixed(2))
          : null;

      const { grade, label: gradeLabel } = classifyLatencyGrade(
        effectiveRttForHandoff ?? 1.5,
        pktLossPct,
        laneInfo.category === 'wired_usb'
      );

      const bandwidthMeasured =
        (node.bandwidthMeasured ?? cw?.bandwidthMeasured) !== false;
      const rawProto = node.negotiatedProtocol ?? cw?.negotiatedProtocol;
      const negotiatedProtocol =
        rawProto === 'v10_legacy'
          ? 'V10 LEGACY'
          : rawProto === 'webgpu'
            ? 'WEBGPU'
            : rawProto === 'local_ipc'
              ? 'LOCAL IPC'
              : 'V11 HMAC';

      return {
        nodeId: node.nodeId,
        label: hwDev?.model || node.label,
        osType: node.osType,
        platform: hwDev?.platform || node.platform,
        ip: hwDev?.ip || cw?.ip || node.ip,
        rpcPort: hwDev?.rpcPort || cw?.rpcPort || node.rpcPort || 50052,
        linkType,
        laneShortLabel: laneInfo.shortLabel,
        laneColor: laneInfo.color,
        isStandby: Boolean(node.pruned || node.allocatedLayers === 0),
        handshakeVerified: Boolean(
          hwDev?.handshakeVerified ?? cw?.handshakeVerified ?? node.handshakeVerified ?? true
        ),
        probeSource,
        telemetrySource,
        isCollecting: summary.isCollecting,
        sampleCount: summary.sampleCount,
        lastMeasuredAtMs: historyEntry?.lastMeasuredAtMs ?? null,
        currentRttMs: summary.currentRttMs,
        minRttMs: summary.minRttMs,
        maxRttMs: summary.maxRttMs,
        p50RttMs: summary.p50RttMs,
        p95RttMs: summary.p95RttMs,
        jitterMs: summary.jitterMs,
        pktLossPct,
        bandwidthMbps,
        bandwidthMeasured,
        negotiatedProtocol,
        activationRttMs,
        samples: historyEntry?.samples ?? [],
        grade,
        gradeLabel,
        allocatedLayers: node.allocatedLayers,
        layerStart: node.layerStart,
        layerEnd: node.layerEnd,
      };
    });
  }, [
    activeModel.embeddingLength,
    connectedWorkers,
    hardwareDeviceLookup,
    pingHistoryByNode,
    topologyWorkers,
  ]);

  const workerLatencyById = useMemo(() => {
    const map = new Map<string, WorkerLatencyTelemetry>();
    for (const item of workerLatencyList) {
      map.set(item.nodeId, item);
    }
    return map;
  }, [workerLatencyList]);

  const filteredWorkerLatencyList = useMemo(() => {
    if (transportFilter === 'all') return workerLatencyList;
    return workerLatencyList.filter(
      (item) => classifyTransportLane(item.linkType).category === transportFilter
    );
  }, [transportFilter, workerLatencyList]);

  const fleetPingSummary = useMemo(() => {
    const activeSharded = workerLatencyList.filter((w) => !w.isStandby);
    const pool = activeSharded.length > 0 ? activeSharded : workerLatencyList;
    if (pool.length === 0) {
      return {
        avgRttMs: null as number | null,
        tailP95RttMs: null as number | null,
        avgJitterMs: null as number | null,
        pipelineRoundTripMs: null as number | null,
        liveProbedCount: 0,
      };
    }

    const rttVals = pool
      .map((item) => item.currentRttMs)
      .filter((v): v is number => v !== null && Number.isFinite(v));
    const p95Vals = pool
      .map((item) => item.p95RttMs)
      .filter((v): v is number => v !== null && Number.isFinite(v));
    const jitterVals = pool
      .map((item) => item.jitterMs)
      .filter((v): v is number => v !== null && Number.isFinite(v));
    const handoffVals = activeSharded
      .map((item) => item.activationRttMs)
      .filter((v): v is number => v !== null && Number.isFinite(v));

    const avgRttMs =
      rttVals.length > 0 ? rttVals.reduce((sum, v) => sum + v, 0) / rttVals.length : null;
    const tailP95RttMs = p95Vals.length > 0 ? Math.max(...p95Vals) : null;
    const avgJitterMs =
      jitterVals.length > 0
        ? jitterVals.reduce((sum, v) => sum + v, 0) / jitterVals.length
        : null;
    const pipelineRoundTripMs =
      handoffVals.length > 0 ? handoffVals.reduce((sum, v) => sum + v, 0) : null;
    const liveProbedCount = workerLatencyList.filter(
      (w) => w.telemetrySource === 'live'
    ).length;

    return {
      avgRttMs,
      tailP95RttMs,
      avgJitterMs,
      pipelineRoundTripMs,
      liveProbedCount,
    };
  }, [workerLatencyList]);

  const handleSimQuickChange = async (patch: Partial<ClusterSimulationConfig>) => {
    if (!onUpdateSimulation) return;
    setUpdatingSim(true);
    try {
      await onUpdateSimulation(patch);
    } finally {
      setUpdatingSim(false);
    }
  };

  // Per-tensor sample inspection profiles across all active nodes
  const inspectedTensors = useMemo(() => {
    const items: Array<{
      name: string;
      shape: string;
      quant: string;
      sizeMb: number;
      nodeLabel: string;
      accelBadge: string;
      residency: 'RAM' | 'VRAM' | 'LPDDR5 / Unified';
    }> = [];

    items.push({
      name: 'token_embd.weight',
      shape: `[${activeModel.embeddingLength || 4096}, ${activeModel.vocabSize || 151936}]`,
      quant: activeModel.quant || 'Q4_K_M',
      sizeMb: Math.round(activeModel.sizeMb * 0.05),
      nodeLabel: master?.label || 'Master Host',
      accelBadge: master?.accelerationProfile?.badgeLabel || 'CUDA / Host',
      residency: master?.safeVramMb > 0 ? 'VRAM' : 'RAM',
    });

    for (const node of activeNodes) {
      if (node.allocatedLayers <= 0) continue;
      const sampleLayer = node.layerStart;
      const isAndroid = node.osType === 'android';
      items.push({
        name: `blk.${sampleLayer}.attn_qkv.weight`,
        shape: `[${activeModel.embeddingLength || 4096}, ${activeModel.embeddingLength || 4096}]`,
        quant: activeModel.quant || 'Q4_K_M',
        sizeMb: Math.max(12, Math.round((node.allocatedMb / Math.max(1, node.allocatedLayers)) * 0.32)),
        nodeLabel: node.label,
        accelBadge: node.accelerationProfile?.badgeLabel || node.backendDriver,
        residency: isAndroid ? 'LPDDR5 / Unified' : node.safeVramMb > 0 ? 'VRAM' : 'RAM',
      });
      items.push({
        name: `blk.${node.layerEnd}.ffn_down.weight`,
        shape: `[${activeModel.embeddingLength || 4096}, 14336]`,
        quant: activeModel.quant || 'Q4_K_M',
        sizeMb: Math.max(18, Math.round((node.allocatedMb / Math.max(1, node.allocatedLayers)) * 0.52)),
        nodeLabel: node.label,
        accelBadge: node.accelerationProfile?.badgeLabel || node.backendDriver,
        residency: isAndroid ? 'LPDDR5 / Unified' : node.safeVramMb > 0 ? 'VRAM' : 'RAM',
      });
    }

    items.push({
      name: 'output.weight',
      shape: `[${activeModel.embeddingLength || 4096}, ${activeModel.vocabSize || 151936}]`,
      quant: activeModel.quant || 'Q4_K_M',
      sizeMb: Math.round(activeModel.sizeMb * 0.05),
      nodeLabel: master?.label || 'Master Host',
      accelBadge: master?.accelerationProfile?.badgeLabel || 'CUDA / Host',
      residency: master?.safeVramMb > 0 ? 'VRAM' : 'RAM',
    });

    return items;
  }, [activeModel, activeNodes, master]);

  // Adaptive SVG Topology Dimensions for 1 to 14 nodes
  const svgW = 920;
  const rowStep = topologyWorkers.length > 8 ? 64 : topologyWorkers.length > 5 ? 72 : 82;
  const svgH = Math.max(240, topologyWorkers.length * rowStep + 44);
  const masterX = 132;
  const masterY = svgH / 2;
  const workerX = 765;

  if (!master) {
    return (
      <div className="space-y-4 max-w-6xl mx-auto">
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-6 text-center space-y-3">
          <p className="text-sm text-[var(--text-primary)] font-medium">Load a model to see layer placement</p>
          {onOpenModels && (
            <button
              type="button"
              onClick={onOpenModels}
              className="px-3.5 py-1.5 rounded-md bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition-colors"
            >
              Browse &amp; Load Model
            </button>
          )}
        </div>
      </div>
    );
  }

  const masterOnlyPct = plan.masterOnlyCoveragePct ?? plan.coveragePct;

  return (
    <div className="space-y-4 max-w-6xl mx-auto">
      {/* Top Action & Quick Fleet Scenario Bar */}
      <div className="p-3.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="p-2 rounded-md bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/20">
              <Network className="w-5 h-5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                  Multi-Transport Ring &amp; Layer Sharding Topology
                </h2>
                <span className="text-xs font-mono-num text-[var(--text-muted)]">
                  · {activeNodes.length} Active · {standbyWorkers.length} Standby · {(plan.estimatedHandoffMs ?? 0).toFixed(1)} ms/tok handoff
                </span>
                {updatingSim && <Loader2 className="w-3.5 h-3.5 animate-spin text-emerald-500" />}
              </div>
              <p className="text-xs text-[var(--text-muted)]">
                Contiguous non-uniform layer blocks ordered by measured link RTT p95 across Thunderbolt 4, Ethernet Switch, USB-C 3.2, 5 GHz, and 2.4 GHz Rescue
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {onVerifyVmLab && (
              <button
                type="button"
                disabled={verifyingVms}
                onClick={async () => {
                  setVerifyingVms(true);
                  try {
                    await onVerifyVmLab();
                  } finally {
                    setVerifyingVms(false);
                  }
                }}
                className="px-3 py-1.5 rounded-md border border-emerald-500/40 bg-emerald-500/10 hover:bg-emerald-500/20 text-emerald-600 dark:text-emerald-300 text-xs font-semibold inline-flex items-center gap-1.5 transition-colors disabled:opacity-50"
              >
                {verifyingVms ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <Activity className="w-3.5 h-3.5" />
                )}
                <span>{verifyingVms ? 'Verifying VMs...' : 'Verify Live VMs (10 Stages)'}</span>
              </button>
            )}
            {onConnectUsb && (
              <button
                type="button"
                onClick={onConnectUsb}
                className="px-2.5 py-1.5 rounded-md border border-sky-500/30 bg-sky-500/10 hover:bg-sky-500/20 text-sky-600 dark:text-sky-300 text-xs font-medium transition-colors"
              >
                USB Sync
              </button>
            )}
            {onRefresh && (
              <button
                type="button"
                disabled={pingingNow}
                onClick={() => void triggerLiveHardwarePing()}
                className="px-2.5 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-[var(--text-secondary)] hover:text-[var(--text-primary)] text-xs font-medium inline-flex items-center gap-1.5 transition-colors disabled:opacity-60"
              >
                <RefreshCw className={`w-3.5 h-3.5 ${pingingNow ? 'animate-spin text-emerald-500' : ''}`} />
                <span>{pingingNow ? 'Probing...' : 'Ping & Probe'}</span>
              </button>
            )}
            {onAutoBalance && (
              <button
                type="button"
                onClick={onAutoBalance}
                className="px-3 py-1.5 rounded-md border border-emerald-500/40 bg-emerald-500/10 hover:bg-emerald-500/20 text-emerald-600 dark:text-emerald-400 text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
              >
                <Sparkles className="w-3.5 h-3.5" />
                <span>Auto-Balance</span>
              </button>
            )}
            {onStopAndFree && (
              <button
                type="button"
                onClick={onStopAndFree}
                className="px-3 py-1.5 rounded-md border border-rose-500/40 bg-rose-500/10 hover:bg-rose-500/20 text-rose-600 dark:text-rose-300 text-xs font-medium transition-colors"
              >
                Stop &amp; Free RAM
              </button>
            )}
          </div>
        </div>

        {/* Compact Scenario & 1-10 Android Selector Strip */}
        {onUpdateSimulation && simulationConfig && (
          <div className="pt-2.5 border-t border-[var(--border-subtle)] flex flex-wrap items-center justify-between gap-2 text-xs">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[11px] font-mono-num uppercase tracking-wider text-[var(--text-muted)] mr-1 flex items-center gap-1">
                <Server className="w-3.5 h-3.5 text-emerald-500" />
                Fleet Preset:
              </span>
              {[
                { id: '3vm_baseline_android_linux', label: '3-VM Baseline (1 Master + 1 Linux + 1 Android)' },
                { id: 'flagship_70b_6android_1linux', label: '70B (6 Android + 1 Linux)' },
                { id: 'extreme_120b_10android_2linux', label: '120B (10 Android + 2 Linux)' },
                { id: 'legacy_4gb_rescue', label: 'Legacy 4GB GTX 1050 Ti + 5 Android' },
                { id: 'crowded_24ghz_stress', label: '72B 2.4 GHz Rescue (8 Android)' },
                { id: 'live_host', label: 'Live Host' },
              ].map((p) => (
                <button
                  key={p.id}
                  type="button"
                  disabled={updatingSim}
                  onClick={() =>
                    handleSimQuickChange({
                      scenarioId: p.id as ClusterSimulationConfig['scenarioId'],
                    })
                  }
                  className={`px-2.5 py-1 rounded border text-[11px] transition-colors ${
                    simulationConfig.scenarioId === p.id
                      ? 'border-emerald-500/50 bg-[var(--accent-soft)] text-[var(--accent)] font-semibold'
                      : 'border-[var(--border-subtle)] bg-[var(--surface-2)] text-[var(--text-secondary)] hover:text-[var(--text-primary)]'
                  }`}
                >
                  {p.label}
                </button>
              ))}
            </div>

            <div className="flex items-center gap-3 font-mono-num text-[11px]">
              <label className="flex items-center gap-1.5 text-[var(--text-muted)]">
                <span>Android:</span>
                <input
                  type="range"
                  min={1}
                  max={10}
                  value={Math.max(1, simulationConfig.androidCount)}
                  onChange={(e) =>
                    handleSimQuickChange({
                      enabled: true,
                      scenarioId: 'custom',
                      androidCount: Number(e.target.value),
                    })
                  }
                  className="w-20 accent-emerald-500 cursor-pointer"
                />
                <span className="text-[var(--text-primary)] font-semibold">
                  {simulationConfig.androidCount}
                </span>
              </label>
              <label className="flex items-center gap-1.5 text-[var(--text-muted)]">
                <span>Linux:</span>
                <select
                  value={simulationConfig.linuxWorkerCount}
                  onChange={(e) =>
                    handleSimQuickChange({
                      enabled: true,
                      scenarioId: 'custom',
                      linuxWorkerCount: Number(e.target.value),
                    })
                  }
                  className="rounded border border-[var(--border-subtle)] bg-[var(--surface-2)] px-1.5 py-0.5 text-[var(--text-primary)]"
                >
                  <option value={0}>0</option>
                  <option value={1}>1</option>
                  <option value={2}>2</option>
                  <option value={3}>3</option>
                </select>
              </label>
            </div>
          </div>
        )}

        {/* Live Background VM Supervisor & Last Verification Status Strip */}
        {(vmLabProcesses.length > 0 || lastVmVerificationReport) && (
          <div className="pt-2 border-t border-[var(--border-subtle)] flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono-num text-[var(--text-muted)]">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-emerald-600 dark:text-emerald-400 font-semibold">
                ● Live VM Supervisor Active:
              </span>
              <span>
                {vmLabProcesses.filter((v) => v.role !== 'RogueSpoof').length} isolated background VMs listening (TCP GGUF_PROBE_V11/V10 + BWPR)
              </span>
              {vmLabProcesses
                .filter((v) => v.role === 'LinuxWorker' || v.role === 'AndroidWorker')
                .slice(0, 4)
                .map((v) => (
                  <span
                    key={v.id}
                    className="px-1.5 py-0.5 rounded bg-[var(--surface-2)] border border-[var(--border-subtle)] text-[10px] text-[var(--text-secondary)]"
                  >
                    {v.id} (PID {v.pid} · {v.ip}:{v.port})
                  </span>
                ))}
            </div>
            {lastVmVerificationReport && (
              <span
                className={`font-semibold ${
                  lastVmVerificationReport.overallPassed
                    ? 'text-emerald-600 dark:text-emerald-400'
                    : 'text-rose-600 dark:text-rose-400'
                }`}
              >
                Pre-HW Gate: {lastVmVerificationReport.passedStages}/{lastVmVerificationReport.totalStages} Stages PASS ({lastVmVerificationReport.stages.reduce((s, st) => s + st.durationMs, 0)} ms)
              </span>
            )}
          </div>
        )}
      </div>

      {/* Degraded Fallback or Compatibility / Fit Deficit Strip */}
      {(plan.degradedFallback ||
        (!plan.fitsSafely && (plan.fitVerdict === 'Does Not Fit' || (plan.overflowMb ?? 0) > 0)) ||
        (plan.compatibility?.blockers.length ?? 0) > 0) && (
        <div
          role="status"
          className={`rounded-lg border px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-3 text-xs ${
            plan.degradedFallback
              ? 'border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200'
              : 'border-rose-500/40 bg-rose-500/10 text-rose-800 dark:text-rose-200'
          }`}
        >
          <div className="min-w-0">
            <span className="font-semibold">
              {plan.degradedFallback
                ? `Degraded Fallback · Master-Only Mode${(plan.assignmentEpoch ?? 0) > 0 ? ` (Epoch #${plan.assignmentEpoch})` : ''}`
                : plan.compatibility?.blockers.length
                  ? `Compatibility Blocker: ${plan.compatibility.blockers[0].title}`
                  : `Does Not Fit · ${Math.round(plan.overflowMb ?? 0)} MB Memory Deficit`}
            </span>
            <span className="mx-1.5 opacity-60">·</span>
            <span className="break-words">
              {plan.degradedFallback
                ? plan.degradedReason || 'Remote worker failed verification; workers rolled back cleanly.'
                : plan.compatibility?.blockers[0]?.detail || plan.doesNotFitReason || ''}
            </span>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {plan.degradedFallback && onAutoBalance && (
              <button
                type="button"
                onClick={onAutoBalance}
                className="px-2.5 py-1 rounded border border-amber-500/50 bg-white/80 dark:bg-slate-900/80 text-xs font-semibold whitespace-nowrap"
              >
                Retry Distributed Load
              </button>
            )}
            {onOpenModels && (
              <button
                type="button"
                onClick={onOpenModels}
                className="px-2.5 py-1 rounded border border-current/30 text-xs font-medium whitespace-nowrap"
              >
                Models Catalog
              </button>
            )}
          </div>
        </div>
      )}

      {/* PC Alone vs. Multi-Node Cluster Capacity Bar (70B-120B Proof Strip) */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3.5 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
        <div className="space-y-0.5">
          <div className="text-xs font-semibold text-[var(--text-primary)] flex items-center gap-2">
            <Cpu className="w-3.5 h-3.5 text-emerald-500" />
            <span>
              {activeModel.name} ({activeModel.totalParamsB}B · {formatMem(plan.neededMb)} total need incl. {plan.kvCacheTotalMb} MB KV cache)
            </span>
          </div>
          <div className="text-[11px] font-mono-num text-[var(--text-muted)]">
            Single PC Safe Cap: {formatMem(plan.masterOnlySafePoolMb ?? master.effectiveCapMb)} ({masterOnlyPct}% coverage) → Multi-Node Cluster Pool: {formatMem(plan.totalSafePoolMb)} ({plan.coveragePct}% coverage · -ub {plan.recommendedUbatchSize ?? 256})
          </div>
        </div>
        <div className="flex items-center gap-3 font-mono-num text-xs shrink-0">
          <div className="px-2.5 py-1 rounded border border-[var(--border-subtle)] bg-[var(--surface-2)]">
            <span className="text-[var(--text-muted)]">PC Alone: </span>
            <span className={masterOnlyPct < 100 ? 'text-amber-500 font-semibold' : 'text-emerald-500 font-semibold'}>
              {masterOnlyPct}%
            </span>
          </div>
          <div
            className={`px-2.5 py-1 rounded border ${
              plan.fitVerdict === 'Does Not Fit'
                ? 'border-rose-500/40 bg-rose-500/10'
                : plan.degradedFallback
                  ? 'border-amber-500/40 bg-amber-500/10'
                  : 'border-emerald-500/30 bg-emerald-500/10'
            }`}
          >
            <span className="text-[var(--text-muted)]">Cluster Fit: </span>
            <span
              className={`font-bold ${
                plan.fitVerdict === 'Does Not Fit'
                  ? 'text-rose-600 dark:text-rose-400'
                  : plan.degradedFallback
                    ? 'text-amber-600 dark:text-amber-400'
                    : 'text-emerald-600 dark:text-emerald-400'
              }`}
            >
              {plan.coveragePct}% ({plan.fitVerdict})
            </span>
          </div>
        </div>
      </div>

      {/* Topology Canvas Section (High-contrast dark telemetry canvas with live ping overlays) */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[#090D16] p-4 overflow-x-auto">
        <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
          <span className="text-xs font-mono-num uppercase tracking-wider text-slate-300 font-semibold flex items-center gap-1.5">
            <Activity className="w-3.5 h-3.5 text-emerald-400" />
            Live Multi-Transport Star / Ring Topology ({1 + topologyWorkers.length} Nodes)
          </span>
          <div className="flex flex-wrap items-center gap-3 text-[11px] font-mono-num text-slate-400 tabular-nums">
            <span>
              Avg Ping: <strong className="text-emerald-400">{formatRttMs(fleetPingSummary.avgRttMs)}</strong>
            </span>
            <span>·</span>
            <span>
              Tail P95: <strong className="text-amber-400">{formatRttMs(fleetPingSummary.tailP95RttMs)}</strong>
            </span>
            <span>·</span>
            <span>
              Throughput: <strong className="text-emerald-400">{plannedSpeed === null ? 'estimating' : `~${plannedSpeed.toFixed(1)} tok/s`}</strong>
            </span>
            <span>·</span>
            <span>
              Handoff: <strong className="text-sky-400">{(plan.estimatedHandoffMs ?? 0).toFixed(1)} ms/tok</strong>
            </span>
            <span>·</span>
            <span>
              Context: <strong className="text-violet-400">-c {(plan.effectiveContext ?? 4096).toLocaleString()}</strong>
            </span>
          </div>
        </div>

        <svg viewBox={`0 0 ${svgW} ${svgH}`} className="w-full h-auto min-w-[760px] select-none">
          <defs>
            <filter id="glow">
              <feGaussianBlur stdDeviation="2.5" result="coloredBlur" />
              <feMerge>
                <feMergeNode in="coloredBlur" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
          </defs>

          {/* Links between Master and Workers with Live Ping Round-Trip Animation */}
          {topologyWorkers.map((w, idx) => {
            const totalHeight = Math.max(0, (topologyWorkers.length - 1) * rowStep);
            const startY = (svgH - totalHeight) / 2;
            const curY = topologyWorkers.length === 1 ? svgH / 2 : startY + idx * rowStep;
            const isStandby = w.pruned || w.allocatedLayers === 0;
            const latencyInfo = workerLatencyById.get(w.nodeId);
            const laneInfo = classifyTransportLane(latencyInfo?.linkType || w.linkType);
            const strokeColor = isStandby ? '#64748B' : laneInfo.color;
            const accelBadge = w.accelerationProfile?.badgeLabel || w.backendDriver;
            const liveRttMs =
              latencyInfo?.currentRttMs ??
              (Number.isFinite(Number(w.rttMs)) && Number(w.rttMs) > 0 ? Number(w.rttMs) : null);
            const liveP95Ms = latencyInfo?.p95RttMs ?? null;
            const liveJitterMs = latencyInfo?.jitterMs ?? null;
            const isSelected = selectedWorkerId === w.nodeId;
            const pathId = `worker-link-path-${idx}`;
            const pathD = `M ${masterX + 114} ${masterY} C ${(masterX + workerX) / 2 - 20} ${masterY}, ${(masterX + workerX) / 2 - 10} ${curY}, ${workerX - 135} ${curY}`;
            // Scale visual round-trip ping cycle duration proportionally to measured RTT
            const animDurationSec = Math.min(3.4, Math.max(0.95, 0.85 + Math.log10((liveRttMs ?? 1) + 1) * 1.45)).toFixed(2);

            return (
              <g
                key={w.nodeId}
                onClick={() => setSelectedWorkerId((prev) => (prev === w.nodeId ? null : w.nodeId))}
                className="cursor-pointer"
              >
                {/* Curved transport link */}
                <path
                  id={pathId}
                  d={pathD}
                  fill="none"
                  stroke={strokeColor}
                  strokeWidth={isSelected ? '3' : isStandby ? '1.5' : '2.2'}
                  strokeDasharray={isStandby ? '4 5' : undefined}
                  className={isStandby ? 'opacity-45' : 'opacity-90'}
                />

                {/* Animated bidirectional round-trip ping packet along active links */}
                {!isStandby && autoPingEnabled && (
                  <circle r="3.2" fill={strokeColor} filter="url(#glow)">
                    <animateMotion
                      dur={`${animDurationSec}s`}
                      repeatCount="indefinite"
                      keyPoints="0;1;0"
                      keyTimes="0;0.5;1"
                      calcMode="linear"
                      path={pathD}
                    />
                  </circle>
                )}

                {/* Midpoint Transport + Live RTT + Jitter Callout */}
                <g transform={`translate(${(masterX + workerX) / 2 - 84}, ${(masterY + curY) / 2 - 12})`}>
                  <rect
                    width="168"
                    height="24"
                    rx="4"
                    fill="#0D1524"
                    stroke={strokeColor}
                    strokeWidth={isSelected ? '1.8' : '1'}
                  />
                  <text
                    x="84"
                    y="15"
                    textAnchor="middle"
                    fill={strokeColor}
                    fontSize="9.5"
                    fontFamily="monospace"
                    fontWeight="bold"
                  >
                    {laneInfo.shortLabel} · {formatRttMs(liveRttMs)} ({liveJitterMs !== null ? `±${liveJitterMs.toFixed(2)}` : latencyInfo?.telemetrySource === 'estimated' ? 'est' : 'collecting'})
                  </text>
                </g>

                {/* Worker Node Card */}
                <g transform={`translate(${workerX - 135}, ${curY - 26})`}>
                  <rect
                    width="255"
                    height="52"
                    rx="6"
                    fill={isSelected ? '#17253B' : '#111827'}
                    stroke={strokeColor}
                    strokeWidth={isSelected ? '2.2' : '1.5'}
                    strokeDasharray={isStandby ? '4 3' : undefined}
                  />
                  <text x="10" y="17" fill="#F1F5F9" fontSize="10.5" fontWeight="600">
                    {w.osType === 'android' ? '📱 ' : '🖥 '}
                    {w.label.length > 29 ? `${w.label.slice(0, 28)}…` : w.label}
                  </text>
                  <text x="10" y="32" fill={isStandby ? '#FBBF24' : '#38BDF8'} fontSize="9.5" fontFamily="monospace">
                    {isStandby
                      ? `STANDBY (0L) · ${formatMem(w.safeRamMb)} Cap`
                      : `L${w.layerStart}–L${w.layerEnd} (${w.allocatedLayers}L · ${w.sharePct}%) · ${formatMem(w.allocatedMb)}/${formatMem(w.safeRamMb + w.safeVramMb)}`}
                  </text>
                  <text x="10" y="45" fill="#94A3B8" fontSize="9" fontFamily="monospace">
                    RTT {formatRttMs(liveRttMs)} ({liveP95Ms !== null ? `p95 ${formatRttMs(liveP95Ms)}` : latencyInfo?.telemetrySource === 'estimated' ? 'estimated' : 'collecting'}) · {w.tempC.toFixed(0)}°C · {accelBadge.slice(0, 14)}
                  </text>
                </g>
              </g>
            );
          })}

          {/* Master Coordinator Card */}
          <g transform={`translate(${masterX - 114}, ${masterY - 42})`}>
            <rect
              width="228"
              height="84"
              rx="8"
              fill="#0F172A"
              stroke="#10B981"
              strokeWidth="2"
              filter="url(#glow)"
            />
            <text x="12" y="22" fill="#34D399" fontSize="11.5" fontWeight="bold">
              ★ {master.label.length > 24 ? `${master.label.slice(0, 23)}…` : master.label}
            </text>
            <text x="12" y="39" fill="#E2E8F0" fontSize="10" fontFamily="monospace">
              L{master.layerStart}–L{master.layerEnd} ({master.allocatedLayers}L · {master.sharePct}%)
            </text>
            <text x="12" y="54" fill="#38BDF8" fontSize="9.5" fontFamily="monospace">
              {master.accelerationProfile?.badgeLabel || master.backendDriver}
            </text>
            <text x="12" y="69" fill="#A78BFA" fontSize="9.5" fontFamily="monospace">
              Alloc: {formatMem(master.allocatedMb)} / {formatMem(master.safeRamMb + master.safeVramMb)}
              {plan.autoNkvo ? ' · -nkvo' : ''}
            </text>
          </g>
        </svg>
      </div>

      {/* Real-Time Worker Latency (Ping) & Round-Trip Telemetry Panel */}
      <div className="rounded-lg border border-slate-200 dark:border-slate-800 bg-white dark:bg-slate-900 p-4 space-y-3.5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <div className="flex items-center gap-2">
              <Radio className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />
              <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-900 dark:text-slate-100">
                Real-Time Worker Latency (Ping) &amp; Round-Trip Telemetry
              </h3>
              <span className="text-[11px] font-mono tabular-nums text-slate-500 dark:text-slate-400">
                · {workerLatencyList.length} {workerLatencyList.length === 1 ? 'Worker' : 'Workers'} ({fleetPingSummary.liveProbedCount} live hardware probe)
              </span>
            </div>
            <p className="text-[11px] text-slate-500 dark:text-slate-400">
              Observed from live hardware probe round-trip times (<code className="font-mono">/api/cluster/hardware</code> v11/v10 handshake samples + link bandwidth serialization)
              {coordinatorFetchRttMs !== null ? ` · Last probe fetch ${coordinatorFetchRttMs.toFixed(1)} ms` : ''}
              {' · '}Updated {new Date(lastPingEpochMs).toLocaleTimeString()}
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {/* Transport Filter Buttons */}
            <div className="inline-flex items-center rounded-md border border-slate-200 dark:border-slate-800 bg-slate-100 dark:bg-slate-800/70 p-0.5 text-[11px]">
              {[
                { id: 'all', label: 'All Links' },
                { id: 'wired_usb', label: 'Wired / USB-C' },
                { id: 'wifi_5g', label: 'Wi-Fi 5GHz' },
                { id: 'wifi_24g', label: '2.4GHz Rescue' },
              ].map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  onClick={() => setTransportFilter(tab.id as PingTransportFilter)}
                  className={`px-2 py-1 rounded text-[11px] font-medium transition-colors ${
                    transportFilter === tab.id
                      ? 'bg-white dark:bg-slate-900 text-emerald-600 dark:text-emerald-400 shadow-2xs'
                      : 'text-slate-600 dark:text-slate-400 hover:text-slate-900 dark:hover:text-slate-200'
                  }`}
                >
                  {tab.label}
                </button>
              ))}
            </div>

            <button
              type="button"
              onClick={() => setAutoPingEnabled((v) => !v)}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-md border text-xs font-medium transition-colors ${
                autoPingEnabled
                  ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                  : 'border-slate-200 dark:border-slate-800 bg-slate-100 dark:bg-slate-800 text-slate-600 dark:text-slate-400'
              }`}
              title={autoPingEnabled ? 'Pause automatic 3-second hardware ping probe' : 'Resume automatic 3-second hardware ping probe'}
            >
              {autoPingEnabled ? <Pause className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}
              <span>{autoPingEnabled ? 'Auto-Ping (3s)' : 'Auto-Ping Paused'}</span>
            </button>

            {onRefresh && (
              <button
                type="button"
                disabled={pingingNow}
                onClick={() => void triggerLiveHardwarePing()}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-semibold transition-colors"
              >
                <RefreshCw className={`w-3.5 h-3.5 ${pingingNow ? 'animate-spin' : ''}`} />
                <span>{pingingNow ? 'Pinging...' : 'Ping Workers Now'}</span>
              </button>
            )}
          </div>
        </div>

        {/* 4-Metric Round-Trip Summary Strip */}
        <div className="grid grid-cols-2 lg:grid-cols-4 gap-2.5">
          <div className="rounded-md border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/60 p-2.5">
            <div className="flex items-center justify-between text-[10px] uppercase tracking-wider text-slate-500 dark:text-slate-400">
              <span>Fleet Mean RTT</span>
              <Gauge className="w-3.5 h-3.5 text-emerald-500" />
            </div>
            <div className="mt-1 font-mono tabular-nums text-base font-bold text-slate-900 dark:text-slate-100">
              {formatRttMs(fleetPingSummary.avgRttMs)}
            </div>
            <div className="text-[10px] font-mono tabular-nums text-slate-500 dark:text-slate-400">
              {workerLatencyList.length === 0 ? 'Master loopback (0.10 ms)' : 'Observed remote workers'}
            </div>
          </div>

          <div className="rounded-md border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/60 p-2.5">
            <div className="flex items-center justify-between text-[10px] uppercase tracking-wider text-slate-500 dark:text-slate-400">
              <span>Tail P95 RTT</span>
              <Activity className="w-3.5 h-3.5 text-sky-500" />
            </div>
            <div className="mt-1 font-mono tabular-nums text-base font-bold text-slate-900 dark:text-slate-100">
              {formatRttMs(fleetPingSummary.tailP95RttMs)}
            </div>
            <div className="text-[10px] font-mono tabular-nums text-slate-500 dark:text-slate-400">
              {fleetPingSummary.tailP95RttMs !== null ? '20-sample rolling window' : 'Collecting samples'}
            </div>
          </div>

          <div className="rounded-md border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/60 p-2.5">
            <div className="flex items-center justify-between text-[10px] uppercase tracking-wider text-slate-500 dark:text-slate-400">
              <span>Mean Link Jitter</span>
              <Wifi className="w-3.5 h-3.5 text-violet-500" />
            </div>
            <div className="mt-1 font-mono tabular-nums text-base font-bold text-slate-900 dark:text-slate-100">
              {fleetPingSummary.avgJitterMs !== null ? `±${fleetPingSummary.avgJitterMs.toFixed(2)} ms` : '--'}
            </div>
            <div className="text-[10px] font-mono tabular-nums text-slate-500 dark:text-slate-400">
              {fleetPingSummary.avgJitterMs !== null ? 'Sample-to-sample ΔRTT' : 'Requires ≥2 live samples'}
            </div>
          </div>

          <div className="rounded-md border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/60 p-2.5">
            <div className="flex items-center justify-between text-[10px] uppercase tracking-wider text-slate-500 dark:text-slate-400">
              <span>Token Activation RTT</span>
              <Network className="w-3.5 h-3.5 text-amber-500" />
            </div>
            <div className="mt-1 font-mono tabular-nums text-base font-bold text-emerald-600 dark:text-emerald-400">
              {fleetPingSummary.pipelineRoundTripMs !== null
                ? `${fleetPingSummary.pipelineRoundTripMs.toFixed(2)} ms/tok`
                : '--'}
            </div>
            <div className="text-[10px] font-mono tabular-nums text-slate-500 dark:text-slate-400">
              RTT + FP16 tensor wire time
            </div>
          </div>
        </div>

        {/* Worker Ping Sparkline Table / Cards */}
        {filteredWorkerLatencyList.length === 0 ? (
          <div className="rounded-md border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/50 p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
            <div className="space-y-1">
              <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                {workerLatencyList.length === 0
                  ? 'No remote RPC workers connected — Master Coordinator running on local PCIe / loopback (0.10 ms RTT)'
                  : 'No connected workers match the selected transport filter'}
              </div>
              <p className="text-[11px] text-slate-500 dark:text-slate-400">
                {workerLatencyList.length === 0
                  ? 'Attach an Android worker over USB-C ADB / Wi-Fi LAN or select a multi-node fleet preset above to inspect real-time worker ping sparklines.'
                  : 'Switch the transport filter back to All Links to inspect all connected workers.'}
              </p>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              {workerLatencyList.length > 0 ? (
                <button
                  type="button"
                  onClick={() => setTransportFilter('all')}
                  className="px-3 py-1.5 rounded-md border border-slate-200 dark:border-slate-700 bg-white dark:bg-slate-900 text-xs font-medium text-slate-700 dark:text-slate-200"
                >
                  Show All Links
                </button>
              ) : (
                onConnectUsb && (
                  <button
                    type="button"
                    onClick={onConnectUsb}
                    className="px-3 py-1.5 rounded-md bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold transition-colors"
                  >
                    Scan USB-C Workers
                  </button>
                )
              )}
            </div>
          </div>
        ) : (
          <div className="overflow-x-auto rounded-md border border-slate-200 dark:border-slate-800">
            <table className="w-full text-left border-collapse text-xs">
              <thead>
                <tr className="border-b border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-slate-950/70 text-[10px] font-mono uppercase tracking-wider text-slate-500 dark:text-slate-400">
                  <th className="py-2.5 px-3">Worker &amp; Endpoint</th>
                  <th className="py-2.5 px-3">Transport &amp; Probe</th>
                  <th className="py-2.5 px-3">Rolling 20-Sample Ping History</th>
                  <th className="py-2.5 px-3 text-right">Current RTT</th>
                  <th className="py-2.5 px-3 text-right">P50 / P95 RTT</th>
                  <th className="py-2.5 px-3 text-right">Jitter / Loss</th>
                  <th className="py-2.5 px-3 text-right">Token Handoff RTT</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-200 dark:divide-slate-800 font-mono tabular-nums">
                {filteredWorkerLatencyList.map((w) => {
                  const isSelected = selectedWorkerId === w.nodeId;
                  const maxScale = Math.max((w.maxRttMs ?? w.currentRttMs ?? 2.0) * 1.15, 2.0);
                  const gradeTextColor =
                    w.grade === 'ULTRA_LOW'
                      ? 'text-emerald-600 dark:text-emerald-400'
                      : w.grade === 'LOW_LATENCY'
                        ? 'text-sky-600 dark:text-sky-400'
                        : w.grade === 'ELEVATED'
                          ? 'text-amber-600 dark:text-amber-400'
                          : 'text-rose-600 dark:text-rose-400';

                  return (
                    <tr
                      key={w.nodeId}
                      onClick={() =>
                        setSelectedWorkerId((prev) => (prev === w.nodeId ? null : w.nodeId))
                      }
                      className={`cursor-pointer transition-colors ${
                        isSelected
                          ? 'bg-emerald-500/10'
                          : 'hover:bg-slate-50 dark:hover:bg-slate-800/50'
                      } ${w.isStandby ? 'opacity-70' : ''}`}
                    >
                      {/* Worker & Endpoint */}
                      <td className="py-2.5 px-3">
                        <div className="flex items-center gap-1.5">
                          <span className="font-sans font-semibold text-xs text-slate-900 dark:text-slate-100 truncate max-w-[180px]">
                            {w.label}
                          </span>
                          <span
                            className={`text-[10px] font-semibold ${
                              w.telemetrySource === 'live'
                                ? 'text-emerald-600 dark:text-emerald-400'
                                : 'text-amber-600 dark:text-amber-400'
                            }`}
                          >
                            · {w.telemetrySource === 'live' ? 'Live' : 'Est.'}
                          </span>
                        </div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400">
                          {w.ip}:{w.rpcPort} ·{' '}
                          <span
                            className={
                              w.negotiatedProtocol === 'V10 LEGACY'
                                ? 'text-amber-600 dark:text-amber-400'
                                : ''
                            }
                          >
                            {w.negotiatedProtocol}
                          </span>
                          {' · '}
                          {w.isStandby
                            ? 'STANDBY (0L)'
                            : `L${w.layerStart}–L${w.layerEnd} (${w.allocatedLayers}L)`}
                        </div>
                      </td>

                      {/* Transport & Probe Source */}
                      <td className="py-2.5 px-3">
                        <div className="flex items-center gap-1.5">
                          <span
                            className="w-2 h-2 rounded-full shrink-0"
                            style={{ backgroundColor: w.laneColor }}
                          />
                          <span className="text-xs font-medium text-slate-800 dark:text-slate-200">
                            {w.laneShortLabel}
                          </span>
                        </div>
                        <div className={`text-[10px] ${gradeTextColor}`}>
                          {w.gradeLabel} ·{' '}
                          {w.probeSource === 'live_hardware_probe'
                            ? 'v11/v10 HW Probe'
                            : w.probeSource === 'worker_heartbeat'
                              ? 'RPC Heartbeat'
                              : 'Plan Estimate'}
                        </div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400">
                          {w.sampleCount} {w.sampleCount === 1 ? 'sample' : 'samples'} ·{' '}
                          {formatSampleAge(w.lastMeasuredAtMs, lastPingEpochMs)}
                        </div>
                      </td>

                      {/* Observed Rolling Sparkline Bar Chart (or Collecting State) */}
                      <td className="py-2.5 px-3">
                        {w.isCollecting ? (
                          <div className="text-[11px] text-slate-500 dark:text-slate-400 leading-tight">
                            <div className="font-medium text-slate-700 dark:text-slate-300">
                              Collecting live RTT samples...
                            </div>
                            <div className="text-[10px]">
                              {w.samples.length === 1
                                ? `1 observed (${formatRttMs(w.samples[0])}) · need ≥2 for jitter`
                                : 'No probe samples recorded yet'}
                            </div>
                          </div>
                        ) : (
                          <div className="flex items-center gap-2">
                            <svg
                              viewBox="0 0 120 26"
                              className="w-32 h-6 overflow-visible shrink-0"
                              aria-label={`Rolling ping history for ${w.label}`}
                            >
                              {w.p95RttMs !== null && (
                                <line
                                  x1={0}
                                  x2={120}
                                  y1={Math.max(2, 24 - (w.p95RttMs / maxScale) * 22)}
                                  y2={Math.max(2, 24 - (w.p95RttMs / maxScale) * 22)}
                                  stroke="#64748B"
                                  strokeWidth="0.6"
                                  strokeDasharray="2 2"
                                />
                              )}
                              {w.samples.map((sample, sIdx) => {
                                const barW = 4.2;
                                const gap = 1.8;
                                const x = sIdx * (barW + gap);
                                const barH = Math.max(3, Math.min(23, (sample / maxScale) * 22));
                                const y = 25 - barH;
                                const barColor =
                                  sample <= 1.5
                                    ? '#10B981'
                                    : sample <= 6.0
                                      ? '#0EA5E9'
                                      : sample <= 14.0
                                        ? '#F59E0B'
                                        : '#F43F5E';
                                const isLatest = sIdx === w.samples.length - 1;
                                return (
                                  <rect
                                    key={sIdx}
                                    x={x}
                                    y={y}
                                    width={barW}
                                    height={barH}
                                    rx={1}
                                    fill={barColor}
                                    opacity={isLatest ? 1 : 0.72}
                                  >
                                    <title>{`Sample #${sIdx + 1}: ${formatRttMs(sample)}`}</title>
                                  </rect>
                                );
                              })}
                            </svg>
                            <div className="text-[10px] text-slate-500 dark:text-slate-400 leading-tight">
                              <div>min {formatRttMs(w.minRttMs)}</div>
                              <div>max {formatRttMs(w.maxRttMs)}</div>
                            </div>
                          </div>
                        )}
                      </td>

                      {/* Current RTT */}
                      <td className="py-2.5 px-3 text-right">
                        <div className={`text-xs font-bold ${gradeTextColor}`}>
                          {formatRttMs(w.currentRttMs)}
                        </div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400">
                          {Math.round(w.bandwidthMbps)} Mbps ({w.bandwidthMeasured ? 'measured' : 'est'})
                        </div>
                      </td>

                      {/* P50 / P95 RTT */}
                      <td className="py-2.5 px-3 text-right">
                        <div className="text-xs text-slate-900 dark:text-slate-100">
                          {w.p50RttMs !== null && w.p95RttMs !== null
                            ? `${formatRttMs(w.p50RttMs)} / ${formatRttMs(w.p95RttMs)}`
                            : '--'}
                        </div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400">
                          {w.p95RttMs !== null ? 'p50 / p95' : 'awaiting ≥2 samples'}
                        </div>
                      </td>

                      {/* Jitter / Packet Loss */}
                      <td className="py-2.5 px-3 text-right">
                        <div className="text-xs text-slate-900 dark:text-slate-100">
                          {w.jitterMs !== null ? `±${w.jitterMs.toFixed(2)} ms` : '--'}
                        </div>
                        <div
                          className={`text-[10px] ${
                            w.pktLossPct > 0.2
                              ? 'text-amber-600 dark:text-amber-400'
                              : 'text-slate-500 dark:text-slate-400'
                          }`}
                        >
                          {w.pktLossPct.toFixed(2)}% loss
                        </div>
                      </td>

                      {/* Token Activation Handoff RTT */}
                      <td className="py-2.5 px-3 text-right">
                        <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                          {w.activationRttMs !== null ? `${w.activationRttMs.toFixed(2)} ms` : '--'}
                        </div>
                        <div className="text-[10px] text-slate-500 dark:text-slate-400">
                          per token hop
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Contiguous Layer Sharding Allocation Timeline */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs font-mono-num">
          <span className="text-[var(--text-primary)] font-semibold flex items-center gap-1.5">
            <Layers className="w-3.5 h-3.5 text-sky-500" />
            Contiguous Layer Sharding Allocation ({activeNodes.length} Shards)
          </span>
          <span className="text-[var(--text-muted)]">
            Total Transformer Blocks: <strong className="text-[var(--text-primary)]">{totalLayers}</strong> (L0 – L{totalLayers - 1}) · --tensor-split {plan.tensorSplitCsv}
          </span>
        </div>

        {/* Proportional Sharding Bar */}
        <div className="h-9 w-full rounded-md bg-[var(--surface-2)] border border-[var(--border-subtle)] overflow-hidden flex p-0.5 gap-0.5">
          {activeNodes.map((node, i) => {
            const pct = Math.max(3, (node.allocatedLayers / totalLayers) * 100);
            const color = NODE_COLORS[i % NODE_COLORS.length];
            return (
              <div
                key={node.nodeId}
                title={`${node.label} (${node.linkType}): L${node.layerStart}–L${node.layerEnd} (${node.allocatedLayers}L, ${formatMem(node.allocatedMb)})`}
                className="h-full rounded-xs flex items-center justify-center px-1 transition-all relative group cursor-pointer"
                style={{
                  width: `${pct}%`,
                  backgroundColor: color.stroke,
                }}
              >
                <span className="text-[10px] font-mono-num font-bold text-white truncate">
                  {node.role === 'Master' ? 'PC' : node.osType === 'linux' ? `LX${i}` : `A${i}`}: L{node.layerStart}–{node.layerEnd}
                </span>
              </div>
            );
          })}
        </div>

        {/* Legend */}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 pt-1 text-[11px] font-mono-num text-[var(--text-muted)]">
          {activeNodes.map((node, i) => {
            const color = NODE_COLORS[i % NODE_COLORS.length];
            return (
              <div key={node.nodeId} className="flex items-center gap-1.5">
                <div className="w-2.5 h-2.5 rounded-xs shrink-0" style={{ backgroundColor: color.stroke }} />
                <span className="text-[var(--text-secondary)] font-medium">{node.label}</span>
                <span className="text-[var(--text-muted)]">
                  L{node.layerStart}–L{node.layerEnd} ({node.allocatedLayers}L · {node.sharePct}%)
                </span>
              </div>
            );
          })}
        </div>
      </div>

      {/* Node Memory & Hardware Acceleration Grid */}
      <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3">
        {allCardNodes.map((node, i) => {
          const cap = Math.max(1, node.safeRamMb + node.safeVramMb);
          const used = node.allocatedMb || 0;
          const rawPct = Math.round((used / cap) * 100);
          const isOverCap = used > cap + 1;
          const pct = Math.min(100, Math.max(0, rawPct));
          const color = NODE_COLORS[i % NODE_COLORS.length];
          const accel = node.accelerationProfile;
          const cw = connectedWorkers.find((w) => w.nodeId === node.nodeId);
          const latencyInfo = workerLatencyById.get(node.nodeId);
          const liveRttMs =
            node.role === 'Master' ? 0.1 : (latencyInfo?.currentRttMs ?? node.rttMs);
          const isSelected = selectedWorkerId === node.nodeId;
          const loadState = node.loadState ?? cw?.loadState ?? null;
          const rawProto = node.negotiatedProtocol ?? cw?.negotiatedProtocol;
          const protoText =
            node.role === 'Master'
              ? 'LOCAL IPC'
              : rawProto === 'v10_legacy'
                ? 'V10 LEGACY'
                : rawProto === 'webgpu'
                  ? 'WEBGPU'
                  : 'V11 HMAC';
          const bwMeasured = (node.bandwidthMeasured ?? cw?.bandwidthMeasured) !== false;

          return (
            <div
              key={node.nodeId}
              onClick={() => {
                if (node.role === 'Worker') {
                  setSelectedWorkerId((prev) => (prev === node.nodeId ? null : node.nodeId));
                }
              }}
              className={`p-3.5 rounded-lg border bg-[var(--surface-1)] space-y-2.5 font-mono-num transition-colors ${
                node.role === 'Worker' ? 'cursor-pointer' : ''
              } ${
                isSelected
                  ? 'border-emerald-500/60 ring-1 ring-emerald-500/30'
                  : 'border-[var(--border-subtle)]'
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 min-w-0">
                  <div
                    className="w-2 h-2 rounded-full shrink-0"
                    style={{ backgroundColor: color.stroke }}
                  />
                  <span className="font-sans text-xs font-semibold text-[var(--text-primary)] truncate">
                    {node.label}
                  </span>
                </div>
                <span className="text-[10px] text-[var(--text-muted)] shrink-0">
                  {protoText} · {node.allocatedLayers > 0 ? `L${node.layerStart}–L${node.layerEnd}` : 'STANDBY'}
                </span>
              </div>

              {/* Acceleration & Fallback line */}
              <div className="text-[11px] text-[var(--text-secondary)] truncate" title={accel?.fallbackReason}>
                {accel?.badgeLabel || node.backendDriver}
                {accel?.fallbackReason ? ` · ${accel.fallbackReason}` : ''}
              </div>

              {/* Safety Cap Usage Bar */}
              <div className="space-y-1">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="text-[var(--text-muted)]">Safe Cap Residency</span>
                  <span className={`font-semibold ${isOverCap ? 'text-rose-600 dark:text-rose-400' : 'text-[var(--text-primary)]'}`}>
                    {formatMem(used)} / {formatMem(cap)} ({rawPct}%{isOverCap ? ' OVER' : ''})
                  </span>
                </div>
                <div className="h-1.5 w-full rounded-xs bg-[var(--surface-2)] overflow-hidden">
                  <div
                    className="h-full transition-all duration-300"
                    style={{
                      width: `${pct}%`,
                      backgroundColor: isOverCap ? '#E11D48' : pct > 88 ? '#F59E0B' : color.stroke,
                    }}
                  />
                </div>
                {node.role === 'Worker' && loadState && (
                  <div
                    className={`text-[10px] truncate ${
                      loadState.phase === 'failed'
                        ? 'text-rose-600 dark:text-rose-400'
                        : loadState.residentLayersVerified
                          ? 'text-emerald-600 dark:text-emerald-400'
                          : 'text-[var(--text-muted)]'
                    }`}
                    title={loadState.errorDetail ?? undefined}
                  >
                    {loadState.phase.toUpperCase()} (E{loadState.assignmentEpoch}) · {Math.round(loadState.residentShardMb)} MB RAM · {Math.round(loadState.diskCacheMb)} MB Disk Cache
                    {loadState.residentLayersVerified
                      ? ` · Verified${typeof loadState.computeLatencyMs === 'number' ? ` (${loadState.computeLatencyMs.toFixed(1)}ms)` : ''}`
                      : ''}
                  </div>
                )}
              </div>

              {/* Footer Telemetry */}
              <div className="pt-2 border-t border-[var(--border-subtle)] flex items-center justify-between text-[10px] text-[var(--text-muted)] tabular-nums">
                <span>
                  {latencyInfo?.linkType || node.linkType} · {formatRttMs(liveRttMs)} · {Math.round(node.bandwidthMbps ?? 0)} Mbps ({node.role === 'Master' || bwMeasured ? 'meas' : 'est'})
                </span>
                <span>
                  {(node.tempC ?? 0).toFixed(1)}°C · {cw ? `${Math.round(cw.cpuUsagePct || 0)}% CPU` : `${Math.round(masterHardware?.cpuUsagePct || 18)}% CPU`}
                </span>
              </div>
            </div>
          );
        })}
      </div>

      {/* Per-Tensor Inspector Card */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] overflow-hidden">
        <button
          type="button"
          onClick={() => setExpandedTensorIndex((v) => !v)}
          className="w-full p-3.5 flex items-center justify-between bg-[var(--surface-1)] hover:bg-[var(--surface-2)] transition-colors text-left"
        >
          <div className="flex items-center gap-2 text-xs font-semibold text-[var(--text-primary)] font-mono-num">
            <Database className="w-4 h-4 text-emerald-500" />
            <span>Distributed GGUF Tensor Residency Map ({inspectedTensors.length} Sample Blocks)</span>
          </div>
          <span className="text-[11px] font-mono-num text-[var(--text-muted)]">
            {expandedTensorIndex ? 'Collapse ▲' : 'Inspect Tensors ▼'}
          </span>
        </button>

        {expandedTensorIndex && (
          <div className="p-3 overflow-x-auto border-t border-[var(--border-subtle)]">
            <table className="w-full text-left text-[11px] font-mono-num text-[var(--text-secondary)]">
              <thead className="border-b border-[var(--border-subtle)] text-[var(--text-muted)] uppercase text-[10px]">
                <tr>
                  <th className="pb-2">Tensor Name</th>
                  <th className="pb-2">Shape</th>
                  <th className="pb-2">Quant</th>
                  <th className="pb-2">Size</th>
                  <th className="pb-2">Assigned Node</th>
                  <th className="pb-2">Acceleration Tier</th>
                  <th className="pb-2">Residency</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--border-subtle)]">
                {inspectedTensors.map((t, idx) => (
                  <tr key={idx} className="hover:bg-[var(--surface-2)]/60 transition-colors">
                    <td className="py-2 text-[var(--text-primary)] font-medium">{t.name}</td>
                    <td className="py-2 text-[var(--text-muted)]">{t.shape}</td>
                    <td className="py-2 text-amber-600 dark:text-amber-400">{t.quant}</td>
                    <td className="py-2 text-sky-600 dark:text-sky-400">{t.sizeMb} MB</td>
                    <td className="py-2 text-[var(--text-secondary)]">{t.nodeLabel}</td>
                    <td className="py-2 text-[var(--text-muted)]">{t.accelBadge}</td>
                    <td className="py-2 text-emerald-600 dark:text-emerald-400">{t.residency}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
};
