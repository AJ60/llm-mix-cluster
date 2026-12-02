import React, { useMemo, useState } from 'react';
import {
  Activity,
  Cpu,
  Database,
  Layers,
  Loader2,
  Network,
  RefreshCw,
  Server,
  Sparkles,
} from 'lucide-react';
import {
  ClusterSimulationConfig,
  ConnectedWorkerInfo,
  EngineRuntimeStatus,
  GgufModelPreset,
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
  engineStatus?: EngineRuntimeStatus | null;
  masterHardware?: MasterHardwareSummary | null;
  simulationConfig?: ClusterSimulationConfig;
  vmLabProcesses?: VmLabProcessInfo[];
  lastVmVerificationReport?: VmLabVerificationReport | null;
  onVerifyVmLab?: () => Promise<VmLabVerificationReport | null>;
  onUpdateSimulation?: (patch: Partial<ClusterSimulationConfig>) => Promise<void>;
  onRefresh?: () => void;
  onAutoBalance?: () => void;
  onStopAndFree?: () => void;
  onConnectUsb?: () => void;
  onOpenModels?: () => void;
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

function classifyTransportLane(linkType: string): {
  lane: string;
  shortLabel: string;
  color: string;
} {
  const lower = (linkType || '').toLowerCase();
  if (lower.includes('thunderbolt') || lower.includes('10g') || lower.includes('2.5g') || lower.includes('1g') || lower.includes('switch')) {
    return { lane: 'Wired Switch / TB4', shortLabel: linkType.replace(' / USB4', '').replace(' Switch', ''), color: '#8B5CF6' };
  }
  if (lower.includes('usb')) {
    return { lane: 'USB-C / ADB Hub', shortLabel: lower.includes('3.2') ? 'USB-C 3.2' : 'USB-C ADB', color: '#0EA5E9' };
  }
  if (lower.includes('2.4')) {
    return { lane: '2.4 GHz Capacity Rescue', shortLabel: '2.4 GHz Rescue', color: '#F59E0B' };
  }
  return { lane: 'Wireless 5 GHz LAN', shortLabel: 'Wi-Fi 5GHz', color: '#10B981' };
}

export const ClusterVisualizerTab: React.FC<ClusterVisualizerTabProps> = ({
  plan,
  activeModel,
  connectedWorkers = [],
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

  const plannedSpeed =
    Number.isFinite(plan.estimatedClusterTokPerSec) && plan.estimatedClusterTokPerSec > 0
      ? plan.estimatedClusterTokPerSec
      : null;

  const master = plan.nodes.find((n) => n.role === 'Master') ?? plan.nodes[0];
  const rawWorkers = plan.nodes.filter(
    (n) => n.role === 'Worker' && n.isConnected && (n.allocatedLayers ?? 0) > 0
  );
  const standbyWorkers = plan.nodes.filter(
    (n) => n.role === 'Worker' && (!n.isConnected || (n.allocatedLayers ?? 0) === 0)
  );

  const workers: PlannedStarNode[] = rawWorkers;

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
                onClick={onRefresh}
                className="px-2.5 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-[var(--text-secondary)] text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
              >
                <RefreshCw className="w-3.5 h-3.5" />
                <span>Probe</span>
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
                {vmLabProcesses.filter((v) => v.role !== 'RogueSpoof').length} isolated background VMs listening (TCP GGUF_PROBE_V10 + BWPR)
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
          <div className="px-2.5 py-1 rounded border border-emerald-500/30 bg-emerald-500/10">
            <span className="text-[var(--text-muted)]">Cluster Fit: </span>
            <span className="text-emerald-600 dark:text-emerald-400 font-bold">
              {plan.coveragePct}% ({plan.fitVerdict})
            </span>
          </div>
        </div>
      </div>

      {/* Topology Canvas Section (High-contrast dark telemetry canvas) */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[#090D16] p-4 overflow-x-auto">
        <div className="flex flex-wrap items-center justify-between gap-2 mb-3">
          <span className="text-xs font-mono-num uppercase tracking-wider text-slate-300 font-semibold flex items-center gap-1.5">
            <Activity className="w-3.5 h-3.5 text-emerald-400" />
            Live Multi-Transport Star / Ring Topology ({1 + topologyWorkers.length} Nodes)
          </span>
          <div className="flex flex-wrap items-center gap-3 text-[11px] font-mono-num text-slate-400">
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

          {/* Links between Master and Workers */}
          {topologyWorkers.map((w, idx) => {
            const totalHeight = Math.max(0, (topologyWorkers.length - 1) * rowStep);
            const startY = (svgH - totalHeight) / 2;
            const curY = topologyWorkers.length === 1 ? svgH / 2 : startY + idx * rowStep;
            const isStandby = w.pruned || w.allocatedLayers === 0;
            const laneInfo = classifyTransportLane(w.linkType);
            const strokeColor = isStandby ? '#64748B' : laneInfo.color;
            const accelBadge = w.accelerationProfile?.badgeLabel || w.backendDriver;

            return (
              <g key={w.nodeId}>
                {/* Curved transport link */}
                <path
                  d={`M ${masterX + 114} ${masterY} C ${(masterX + workerX) / 2 - 20} ${masterY}, ${(masterX + workerX) / 2 - 10} ${curY}, ${workerX - 135} ${curY}`}
                  fill="none"
                  stroke={strokeColor}
                  strokeWidth={isStandby ? '1.5' : '2.2'}
                  strokeDasharray={isStandby ? '4 5' : undefined}
                  className={isStandby ? 'opacity-45' : 'opacity-85'}
                />

                {/* Midpoint Transport + RTT + Handoff Callout */}
                <g transform={`translate(${(masterX + workerX) / 2 - 68}, ${(masterY + curY) / 2 - 11})`}>
                  <rect
                    width="136"
                    height="22"
                    rx="4"
                    fill="#0D1524"
                    stroke={strokeColor}
                    strokeWidth="1"
                  />
                  <text
                    x="68"
                    y="14"
                    textAnchor="middle"
                    fill={strokeColor}
                    fontSize="9.5"
                    fontFamily="monospace"
                    fontWeight="bold"
                  >
                    {laneInfo.shortLabel} · {Number(w.rttMs || 0).toFixed(1)}ms
                  </text>
                </g>

                {/* Worker Node Card */}
                <g transform={`translate(${workerX - 135}, ${curY - 26})`}>
                  <rect
                    width="255"
                    height="52"
                    rx="6"
                    fill="#111827"
                    stroke={strokeColor}
                    strokeWidth="1.5"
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
                    {accelBadge.length > 34 ? `${accelBadge.slice(0, 33)}…` : accelBadge} · {w.tempC.toFixed(0)}°C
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
          const pct = Math.min(100, Math.round((used / cap) * 100));
          const color = NODE_COLORS[i % NODE_COLORS.length];
          const accel = node.accelerationProfile;
          const cw = connectedWorkers.find((w) => w.nodeId === node.nodeId);

          return (
            <div
              key={node.nodeId}
              className="p-3.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] space-y-2.5 font-mono-num"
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
                  {node.allocatedLayers > 0 ? `L${node.layerStart}–L${node.layerEnd}` : 'STANDBY'}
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
                  <span className="text-[var(--text-primary)] font-semibold">
                    {formatMem(used)} / {formatMem(cap)} ({pct}%)
                  </span>
                </div>
                <div className="h-1.5 w-full rounded-xs bg-[var(--surface-2)] overflow-hidden">
                  <div
                    className="h-full transition-all duration-300"
                    style={{
                      width: `${pct}%`,
                      backgroundColor: pct > 88 ? '#F59E0B' : color.stroke,
                    }}
                  />
                </div>
              </div>

              {/* Footer Telemetry */}
              <div className="pt-2 border-t border-[var(--border-subtle)] flex items-center justify-between text-[10px] text-[var(--text-muted)]">
                <span>{node.linkType} · {node.rttMs.toFixed(1)}ms</span>
                <span>
                  {node.tempC.toFixed(1)}°C · {cw ? `${Math.round(cw.cpuUsagePct || 0)}% CPU` : `${Math.round(masterHardware?.cpuUsagePct || 18)}% CPU`}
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
