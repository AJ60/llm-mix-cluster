import React, { useMemo, useState } from 'react';
import {
  Activity,
  Database,
  Layers,
  Network,
  RefreshCw,
  Sparkles,
} from 'lucide-react';
import {
  ConnectedWorkerInfo,
  EngineRuntimeStatus,
  GgufModelPreset,
  MasterHardwareSummary,
  PlannedStarNode,
  StarClusterPlan,
} from '../types/starCluster';

interface ClusterVisualizerTabProps {
  plan: StarClusterPlan;
  activeModel: GgufModelPreset;
  connectedWorkers?: ConnectedWorkerInfo[];
  engineStatus?: EngineRuntimeStatus | null;
  masterHardware?: MasterHardwareSummary | null;
  onRefresh?: () => void;
  onAutoBalance?: () => void;
  onStopAndFree?: () => void;
  onConnectUsb?: () => void;
  onOpenModels?: () => void;
}

const NODE_COLORS = [
  { stroke: '#10B981', fill: '#059669', badge: 'bg-emerald-500/20 text-emerald-400 border-emerald-500/30' },
  { stroke: '#0EA5E9', fill: '#0284C7', badge: 'bg-sky-500/20 text-sky-400 border-sky-500/30' },
  { stroke: '#8B5CF6', fill: '#7C3AED', badge: 'bg-violet-500/20 text-violet-400 border-violet-500/30' },
  { stroke: '#F59E0B', fill: '#D97706', badge: 'bg-amber-500/20 text-amber-400 border-amber-500/30' },
];

function formatMem(mb: number): string {
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`;
  return `${Math.round(mb)} MB`;
}

export const ClusterVisualizerTab: React.FC<ClusterVisualizerTabProps> = ({
  plan,
  activeModel,
  connectedWorkers = [],
  engineStatus = null,
  masterHardware = null,
  onRefresh,
  onAutoBalance,
  onStopAndFree,
  onConnectUsb,
  onOpenModels,
}) => {
  const [expandedTensorIndex, setExpandedTensorIndex] = useState<boolean>(false);
  const plannedSpeed =
    Number.isFinite(plan.estimatedClusterTokPerSec) && plan.estimatedClusterTokPerSec > 0
      ? plan.estimatedClusterTokPerSec
      : null;

  const master = plan.nodes.find((n) => n.role === 'Master') ?? plan.nodes[0];
  const rawWorkers = plan.nodes.filter(
    (n) => n.role === 'Worker' && n.isConnected && (n.allocatedLayers ?? 0) > 0
  );
  const standbyWorkers = plan.nodes.filter(
    (n) => n.role === 'Worker' && n.isConnected && (n.allocatedLayers ?? 0) === 0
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

  // Per-tensor mock inspection profiles for the model layers
  const inspectedTensors = useMemo(() => {
    const items: Array<{
      name: string;
      shape: string;
      quant: string;
      sizeMb: number;
      nodeLabel: string;
      residency: 'RAM' | 'VRAM' | 'Estimated Flash';
    }> = [];

    // Master embeddings
    items.push({
      name: 'token_embd.weight',
      shape: `[${activeModel.embeddingLength || 4096}, ${activeModel.vocabSize || 151936}]`,
      quant: activeModel.quant || 'Q4_K_M',
      sizeMb: Math.round(activeModel.sizeMb * 0.08),
      nodeLabel: master?.label || 'Master Host',
      residency: master?.safeVramMb > 0 ? 'VRAM' : 'RAM',
    });

    // Sample layers across nodes
    for (const node of activeNodes) {
      if (node.allocatedLayers <= 0) continue;
      const sampleLayer = node.layerStart;
      const isCached = node.platform === 'Android';
      items.push({
        name: `blk.${sampleLayer}.attn_q.weight`,
        shape: `[${activeModel.embeddingLength || 4096}, ${activeModel.embeddingLength || 4096}]`,
        quant: activeModel.quant || 'Q4_K_M',
        sizeMb: Math.round((node.allocatedMb / Math.max(1, node.allocatedLayers)) * 0.25),
        nodeLabel: node.label,
        residency: isCached ? 'Estimated Flash' : node.safeVramMb > 0 ? 'VRAM' : 'RAM',
      });
      items.push({
        name: `blk.${sampleLayer}.ffn_gate.weight`,
        shape: `[${activeModel.embeddingLength || 4096}, 11008]`,
        quant: activeModel.quant || 'Q4_K_M',
        sizeMb: Math.round((node.allocatedMb / Math.max(1, node.allocatedLayers)) * 0.45),
        nodeLabel: node.label,
        residency: isCached ? 'Estimated Flash' : node.safeVramMb > 0 ? 'VRAM' : 'RAM',
      });
    }

    // Output lm_head
    items.push({
      name: 'output.weight',
      shape: `[${activeModel.embeddingLength || 4096}, ${activeModel.vocabSize || 151936}]`,
      quant: activeModel.quant || 'Q4_K_M',
      sizeMb: Math.round(activeModel.sizeMb * 0.08),
      nodeLabel: master?.label || 'Master Host',
      residency: master?.safeVramMb > 0 ? 'VRAM' : 'RAM',
    });

    return items;
  }, [activeModel, activeNodes, master]);

  // Topology SVG Dimensions
  const svgW = 860;
  const svgH = Math.max(220, topologyWorkers.length * 90 + 40);
  const masterX = 122;
  const masterY = svgH / 2;
  const workerX = 738;

  // With no model loaded the server reports `plan: null`, so `plan.nodes` is
  // empty. Rendering the topology below would dereference an undefined master
  // and unmount the whole React tree (blank page until reload). All hooks are
  // above this guard, so the hook order stays stable.
  if (!master) {
    return (
      <div className="space-y-4 max-w-6xl mx-auto">
        <div className="flex flex-wrap items-center justify-between gap-3 p-3.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--surface-1)]">
          <div className="flex items-center gap-3">
            <div className="p-2 rounded-lg bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/20">
              <Network className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-sm font-semibold text-[var(--text-primary)]">Cluster Visualizer &amp; Topology</h2>
              <p className="text-xs text-[var(--text-muted)]">No cluster plan available yet</p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            {onConnectUsb && (
              <button
                type="button"
                onClick={onConnectUsb}
                className="px-2.5 py-1.5 rounded-lg border border-sky-500/30 bg-sky-500/10 hover:bg-sky-500/20 text-sky-600 dark:text-sky-300 text-xs font-medium transition-colors"
              >
                USB Sync
              </button>
            )}
            {onRefresh && (
              <button
                type="button"
                onClick={onRefresh}
                className="px-2.5 py-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-2)] hover:opacity-90 text-[var(--text-secondary)] text-xs font-medium inline-flex items-center gap-1.5"
              >
                <RefreshCw className="w-3.5 h-3.5" />
                <span>Probe</span>
              </button>
            )}
          </div>
        </div>
        <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--surface-1)] p-6 text-center space-y-3">
          <p className="text-sm text-[var(--text-primary)] font-medium">Load a model to see layer placement</p>
          <p className="text-xs text-[var(--text-muted)] max-w-md mx-auto">
            The visualizer appears once the master has an active GGUF model and a computed cluster plan.
          </p>
          {onOpenModels && (
            <div className="pt-1 flex justify-center gap-2">
              <button
                type="button"
                onClick={onOpenModels}
                className="px-3.5 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition-colors"
              >
                Browse &amp; Load Model
              </button>
            </div>
          )}
          {connectedWorkers.length > 0 && (
            <div className="pt-4 text-left">
              <p className="text-[11px] font-mono uppercase tracking-wider text-[var(--text-muted)] mb-2">
                Connected workers ({connectedWorkers.length}) — awaiting model
              </p>
              <div className="flex flex-wrap gap-2">
                {connectedWorkers.map((worker) => (
                  <div
                    key={worker.nodeId}
                    className={`px-3 py-2 rounded-lg border text-xs ${
                      worker.nativeRpcReady === false
                        ? 'border-amber-500/30 bg-amber-500/10'
                        : 'border-emerald-500/30 bg-emerald-500/10'
                    }`}
                  >
                    <div className={`font-semibold ${worker.nativeRpcReady === false ? 'text-amber-600 dark:text-amber-300' : 'text-emerald-600 dark:text-emerald-300'}`}>{worker.label}</div>
                    <div className="font-mono text-[10px] text-[var(--text-muted)]">
                      {worker.ip}:{worker.rpcPort} · {worker.linkType} · age {worker.heartbeatAgeS}s
                    </div>
                    {worker.nativeRpcReady === false && (
                      <div className="text-[10px] text-amber-600 dark:text-amber-400 mt-1">
                        Handshake only — native ggml RPC unavailable, 0 layers assigned
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-4 max-w-6xl mx-auto">
      {/* Top Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 p-3.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--surface-1)] shadow-xs">
        <div className="flex items-center gap-3">
          <div className="p-2 rounded-lg bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/20">
            <Network className="w-5 h-5" />
          </div>
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)] flex items-center gap-2">
              <span>Cluster Visualizer &amp; Topology</span>
              <span className="text-[10px] font-mono px-2 py-0.5 rounded-full bg-[var(--surface-2)] text-[var(--text-secondary)] border border-[var(--border-subtle)]">
                {activeNodes.length} Active · {standbyWorkers.length} Standby
              </span>
            </h2>
            <p className="text-xs text-[var(--text-muted)]">
              Proportional layer sharding across Master VRAM and Android Flash/RAM nodes
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {onConnectUsb && (
            <button
              type="button"
              onClick={onConnectUsb}
              className="px-2.5 py-1.5 rounded-lg border border-sky-500/30 bg-sky-500/10 hover:bg-sky-500/20 text-sky-600 dark:text-sky-300 text-xs font-medium transition-colors"
            >
              USB Sync
            </button>
          )}
          {onRefresh && (
            <button
              type="button"
              onClick={onRefresh}
              className="px-2.5 py-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-2)] hover:opacity-90 text-[var(--text-secondary)] text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
            >
              <RefreshCw className="w-3.5 h-3.5" />
              <span>Probe</span>
            </button>
          )}
          {onAutoBalance && (
            <button
              type="button"
              onClick={onAutoBalance}
              className="px-3 py-1.5 rounded-lg border border-emerald-500/40 bg-emerald-500/10 hover:bg-emerald-500/20 text-emerald-600 dark:text-emerald-400 text-xs font-medium inline-flex items-center gap-1.5 transition-colors"
            >
              <Sparkles className="w-3.5 h-3.5" />
              <span>Auto-Balance</span>
            </button>
          )}
          {onStopAndFree && (
            <button
              type="button"
              onClick={onStopAndFree}
              className="px-3 py-1.5 rounded-lg border border-rose-500/40 bg-rose-500/10 hover:bg-rose-500/20 text-rose-600 dark:text-rose-300 text-xs font-medium transition-colors"
            >
              Stop &amp; Free RAM
            </button>
          )}
        </div>
      </div>

      {/* Actionable Suggestions Strip */}
      {(standbyWorkers.length > 0 || workers.length === 0 || plan.fitVerdict === 'Streaming') && (
        <div className="px-4 py-2.5 rounded-xl border border-emerald-500/25 bg-emerald-500/5 flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-2 text-[var(--text-secondary)]">
            <Sparkles className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
            <span>
              <strong className="text-[var(--text-primary)]">Suggestions:</strong>{' '}
              {workers.length === 0
                ? 'No worker shards active yet — run USB Sync to attach connected phones.'
                : standbyWorkers.length > 0
                  ? `${standbyWorkers.length} phone(s) in standby — Auto-Balance or switch to a smaller GGUF to utilize all devices.`
                  : 'Memory fit is tight — try Auto-Balance or a smaller quant.'}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {onConnectUsb && workers.length === 0 && (
              <button
                type="button"
                onClick={onConnectUsb}
                className="px-2.5 py-1 rounded-full bg-sky-500/15 hover:bg-sky-500/25 border border-sky-500/30 text-sky-600 dark:text-sky-300 font-medium transition-colors"
              >
                Sync USB Devices
              </button>
            )}
            {onAutoBalance && (
              <button
                type="button"
                onClick={onAutoBalance}
                className="px-2.5 py-1 rounded-full bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-500/30 text-emerald-700 dark:text-emerald-300 font-medium transition-colors"
              >
                Auto-Balance Shards
              </button>
            )}
            {onOpenModels && (
              <button
                type="button"
                onClick={onOpenModels}
                className="px-2.5 py-1 rounded-full bg-[var(--surface-2)] hover:opacity-90 border border-[var(--border-subtle)] text-[var(--text-secondary)] font-medium transition-colors"
              >
                Browse Smaller Models
              </button>
            )}
          </div>
        </div>
      )}

      {standbyWorkers.length > 0 && (
        <div className="px-4 py-2.5 rounded-xl border border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-200 text-xs flex items-center justify-between gap-3">
          <span>
            <strong>Standby / Fallback:</strong> {standbyWorkers.map((w) => `${w.label} (${w.statusNote || '0L assigned'})`).join(', ')}
          </span>
          {onAutoBalance && (
            <button
              type="button"
              onClick={onAutoBalance}
              className="px-2.5 py-1 rounded-md bg-amber-500/20 hover:bg-amber-500/30 text-amber-900 dark:text-amber-100 font-medium shrink-0"
            >
              Re-Attach RPC
            </button>
          )}
        </div>
      )}

      {/* Topology Canvas Section (High-contrast dark canvas in both modes) */}
      <div className="rounded-xl border border-[var(--border-subtle)] bg-[#0B1220] dark:bg-[#090D14] p-4 overflow-x-auto shadow-inner">
        <div className="flex items-center justify-between mb-2">
          <span className="text-xs font-mono uppercase tracking-wider text-slate-400 font-semibold flex items-center gap-1.5">
            <Activity className="w-3.5 h-3.5 text-emerald-400" />
            Live Star Topology
          </span>
          <span className="text-[11px] font-mono text-slate-400">
            Speed: <strong className="text-emerald-400">{plannedSpeed === null ? 'estimating' : `~${plannedSpeed.toFixed(1)} tok/s`}</strong> · Fit: <strong className="text-sky-400">{plan.fitVerdict}</strong>
          </span>
        </div>

        <svg viewBox={`0 0 ${svgW} ${svgH}`} className="w-full h-auto min-w-[700px] select-none">
          <defs>
            <linearGradient id="linkGradientGreen" x1="0%" y1="0%" x2="100%" y2="0%">
              <stop offset="0%" stopColor="#10B981" stopOpacity="0.8" />
              <stop offset="100%" stopColor="#059669" stopOpacity="0.2" />
            </linearGradient>
            <linearGradient id="linkGradientYellow" x1="0%" y1="0%" x2="100%" y2="0%">
              <stop offset="0%" stopColor="#F59E0B" stopOpacity="0.8" />
              <stop offset="100%" stopColor="#D97706" stopOpacity="0.2" />
            </linearGradient>
            <filter id="glow">
              <feGaussianBlur stdDeviation="3" result="coloredBlur" />
              <feMerge>
                <feMergeNode in="coloredBlur" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
          </defs>

          {/* Links between Master and Workers */}
          {topologyWorkers.map((w, idx) => {
            const startY = (svgH - (topologyWorkers.length * 80)) / 2 + 40;
            const curY = topologyWorkers.length === 1 ? svgH / 2 : startY + idx * 80;
            const isStandby = w.pruned || w.allocatedLayers === 0;
            const isHighLatency = isStandby || (w.rttMs || 0) > 25;
            const strokeColor = isStandby ? '#F59E0B' : isHighLatency ? '#F59E0B' : '#10B981';
            const linkShort =
              w.linkType.toLowerCase().includes('wi-fi') || w.linkType.toLowerCase().includes('wifi')
                ? 'Wi-Fi'
                : 'USB';

            return (
              <g key={w.nodeId}>
                {/* Glowing curved connector line */}
                <path
                  d={`M ${masterX + 102} ${masterY} C ${(masterX + workerX) / 2} ${masterY}, ${(masterX + workerX) / 2} ${curY}, ${workerX - 102} ${curY}`}
                  fill="none"
                  stroke={strokeColor}
                  strokeWidth="2.5"
                  strokeDasharray={isStandby ? '4 6' : '6 3'}
                  filter="url(#glow)"
                  className={`${isStandby ? 'opacity-50' : 'animate-pulse opacity-80'}`}
                />

                {/* Link RTT badge at midpoint */}
                <g transform={`translate(${(masterX + workerX) / 2 - 42}, ${(masterY + curY) / 2 - 12})`}>
                  <rect width="84" height="22" rx="11" fill="#0D1524" stroke={strokeColor} strokeWidth="1" />
                  <text
                    x="42"
                    y="15"
                    textAnchor="middle"
                    fill={strokeColor}
                    fontSize="10"
                    fontFamily="monospace"
                    fontWeight="bold"
                  >
                    {Number(w.rttMs || 0).toFixed(1)}ms · {linkShort}
                  </text>
                </g>

                {/* Worker Node Card */}
                <g
                  transform={`translate(${workerX - 102}, ${curY - 32})`}
                  className="cursor-default"
                >
                  <rect
                    width="204"
                    height="64"
                    rx="10"
                    fill="#111827"
                    stroke={isStandby ? '#F59E0B' : NODE_COLORS[(idx + 1) % NODE_COLORS.length].stroke}
                    strokeWidth="1.5"
                    strokeDasharray={isStandby ? '4 3' : undefined}
                    className="hover:fill-[#1F2937] transition-colors"
                  />
                  <text x="12" y="22" fill="#E2E8F0" fontSize="11" fontWeight="600">
                    {w.label.length > 23 ? `${w.label.slice(0, 22)}…` : w.label}
                  </text>
                  <text x="12" y="38" fill={isStandby ? '#FBBF24' : '#94A3B8'} fontSize="10" fontFamily="monospace">
                    {isStandby ? 'STANDBY (0L)' : `L${w.layerStart}–L${w.layerEnd} (${w.allocatedLayers}L)`}
                  </text>
                  <text x="12" y="52" fill="#38BDF8" fontSize="9" fontFamily="monospace">
                    RAM: {formatMem(w.allocatedMb)} / {formatMem(w.safeRamMb)}
                  </text>
                </g>
              </g>
            );
          })}

          {/* Master Node Card */}
          <g
            transform={`translate(${masterX - 102}, ${masterY - 38})`}
            className="cursor-default"
          >
            <rect
              width="204"
              height="76"
              rx="12"
              fill="#0F172A"
              stroke="#10B981"
              strokeWidth="2"
              filter="url(#glow)"
            />
            <text x="14" y="24" fill="#34D399" fontSize="12" fontWeight="bold">
              ★ {master.label.length > 21 ? `${master.label.slice(0, 20)}…` : master.label}
            </text>
            <text x="14" y="42" fill="#94A3B8" fontSize="10" fontFamily="monospace">
              L{master.layerStart}–L{master.layerEnd} ({master.allocatedLayers}L) · Host
            </text>
            <text x="14" y="56" fill="#38BDF8" fontSize="9" fontFamily="monospace">
              VRAM: {formatMem(master.safeVramMb)} (Offload)
            </text>
            <text x="14" y="68" fill="#A78BFA" fontSize="9" fontFamily="monospace">
              Allocated: {formatMem(master.allocatedMb)}
            </text>
          </g>
        </svg>
      </div>

      {/* Layer Sharding Timeline */}
      <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-2">
        <div className="flex items-center justify-between text-xs font-mono">
          <span className="text-[var(--text-primary)] font-semibold flex items-center gap-1.5">
            <Layers className="w-3.5 h-3.5 text-sky-500 dark:text-sky-400" />
            Contiguous Layer Sharding Allocation
          </span>
          <span className="text-[var(--text-muted)]">
            Total Model Layers: <strong className="text-[var(--text-primary)]">{totalLayers}</strong> (L0 – L{totalLayers - 1})
          </span>
        </div>

        {/* Timeline Bar */}
        <div className="h-9 w-full rounded-lg bg-[var(--surface-2)] border border-[var(--border-subtle)] overflow-hidden flex p-0.5 gap-0.5">
          {activeNodes.map((node, i) => {
            const pct = Math.max(4, (node.allocatedLayers / totalLayers) * 100);
            const color = NODE_COLORS[i % NODE_COLORS.length];
            return (
              <div
                key={node.nodeId}
                title={`${node.label}: L${node.layerStart}–L${node.layerEnd} (${node.allocatedLayers} layers, ${formatMem(node.allocatedMb)})`}
                className="h-full rounded-md flex items-center justify-center px-1.5 transition-all relative group cursor-pointer"
                style={{
                  width: `${pct}%`,
                  backgroundColor: color.stroke,
                }}
              >
                <span className="text-[10px] font-mono font-bold text-white truncate drop-shadow-xs">
                  {node.role === 'Master' ? 'Host' : `W${i}`}: L{node.layerStart}–L{node.layerEnd}
                </span>
              </div>
            );
          })}
        </div>

        {/* Timeline Legend */}
        <div className="flex flex-wrap items-center gap-4 pt-1 text-[11px] font-mono text-[var(--text-muted)]">
          {activeNodes.map((node, i) => {
            const color = NODE_COLORS[i % NODE_COLORS.length];
            return (
              <div key={node.nodeId} className="flex items-center gap-1.5">
                <div className="w-2.5 h-2.5 rounded-xs" style={{ backgroundColor: color.stroke }} />
                <span className="text-[var(--text-secondary)] font-medium">{node.label}</span>
                <span className="text-[var(--text-muted)]">
                  ({node.allocatedLayers}L · {((node.allocatedLayers / totalLayers) * 100).toFixed(0)}%)
                </span>
              </div>
            );
          })}
        </div>

        {plan.tierAllocations && plan.tierAllocations.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 pt-2 border-t border-[var(--border-subtle)]/60">
            <span className="text-[10px] font-mono uppercase tracking-wider text-[var(--text-muted)] mr-1">
              Compute Tiers:
            </span>
            {plan.tierAllocations.map((tier) => (
              <span
                key={tier.tierId}
                className="text-[10px] font-mono px-2 py-0.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-[var(--text-secondary)]"
              >
                <span className="font-semibold text-[var(--text-primary)]">{tier.devId}</span>{' '}
                {tier.label.replace(/^Master\s+/, '')}: {tier.layerCount}L ({tier.tensorSplitPct.toFixed(0)}%)
                {tier.ramBoostMb > 0 ? ` · +${formatMem(tier.ramBoostMb)} Boost` : ''}
              </span>
            ))}
          </div>
        )}
      </div>

      {/* VRAM / RAM Usage Gauges Grid */}
      <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
        {allCardNodes.map((node, i) => {
          const cap = node.safeRamMb + node.safeVramMb || 1;
          const used = node.allocatedMb || 0;
          const pct = Math.min(100, Math.round((used / cap) * 100));
          const overCap = used > cap + 1;
          const color = NODE_COLORS[i % NODE_COLORS.length];

          const cw = connectedWorkers.find((w) => w.nodeId === node.nodeId);
          const activeRpc = engineStatus?.activeRpcEndpoints || [];
          const isComputing = (engineStatus?.activeTurns ?? 0) > 0;
          const workerEndpoint = cw ? `${cw.ip}:${cw.ggmlRpcPort || cw.rpcPort}` : '';
          const isAttachedInEngine =
            node.role === 'Master'
              ? Boolean(engineStatus?.running)
              : Boolean(engineStatus?.running && workerEndpoint && activeRpc.includes(workerEndpoint));
          const liveState =
            node.role === 'Master'
              ? isComputing
                ? 'COMPUTING'
                : engineStatus?.running
                  ? 'READY'
                  : 'OFFLINE'
              : cw?.connectionStatus === 'reconnecting'
                ? 'RECONNECTING'
                : isAttachedInEngine
                  ? isComputing
                    ? 'COMPUTING'
                    : 'ATTACHED'
                  : engineStatus?.running && node.allocatedLayers > 0
                    ? 'NEEDS REBALANCE'
                    : 'STANDBY';
          const backendLabel =
            node.role === 'Master'
              ? masterHardware?.gpuName
                ? `${masterHardware.gpuName} (${masterHardware.cpuCores}C)`
                : node.safeVramMb > 0
                  ? `Vulkan GPU (${masterHardware?.cpuCores || 8}C)`
                  : `Host CPU (${masterHardware?.cpuCores || 8}C)`
              : cw?.backendType || (cw?.nativeRpcReady ? 'ARM NEON CPU' : 'Handshake Only');

          return (
            <div
              key={node.nodeId}
              className="p-3.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--surface-1)] space-y-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 min-w-0">
                  <div
                    className={`w-2 h-2 rounded-full shrink-0 ${liveState === 'COMPUTING' ? 'animate-ping' : ''}`}
                    style={{ backgroundColor: color.stroke }}
                  />
                  <span className="text-xs font-semibold text-[var(--text-primary)] truncate max-w-[140px]">
                    {node.label}
                  </span>
                </div>
                <span
                  className={`text-[10px] font-mono px-1.5 py-0.5 rounded-md border shrink-0 ${
                    liveState === 'COMPUTING'
                      ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-300 border-emerald-500/40 font-bold'
                      : liveState === 'ATTACHED' || liveState === 'READY'
                        ? 'bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border-emerald-500/30'
                        : liveState === 'NEEDS REBALANCE' || liveState === 'RECONNECTING'
                          ? 'bg-amber-500/15 text-amber-600 dark:text-amber-300 border-amber-500/30'
                          : 'bg-[var(--surface-2)] text-[var(--text-secondary)] border-[var(--border-subtle)]'
                  }`}
                >
                  {liveState}
                </span>
              </div>

              {/* Progress Bar */}
              <div className="space-y-1">
                <div className="flex items-center justify-between text-[11px] font-mono">
                  <span className="text-[var(--text-muted)]">Safety Cap Usage</span>
                  <span className="text-[var(--text-primary)] font-semibold">{pct}%</span>
                </div>
                <div className="h-2 w-full rounded-full bg-[var(--surface-2)] overflow-hidden">
                  <div
                    className="h-full rounded-full transition-all duration-500"
                    style={{
                      width: `${pct}%`,
                      backgroundColor: pct > 85 ? '#EF4444' : color.stroke,
                    }}
                  />
                </div>
                <div className="flex items-center justify-between text-[10px] font-mono text-[var(--text-muted)] pt-0.5">
                  <span>Allocated: {formatMem(used)}</span>
                  <span>Safe Cap: {formatMem(cap)}</span>
                </div>
                {node.role === 'Master' && (masterHardware || (node.totalRamMb ?? 0) > 0) && (
                  <div className="text-[10px] font-mono text-[var(--text-secondary)] space-y-0.5 pt-1 border-t border-[var(--border-subtle)]/60">
                    <div>
                      RAM: {formatMem(masterHardware?.availableRamMb ?? node.availableRamMb ?? 0)} free /{' '}
                      {formatMem(masterHardware?.totalRamMb ?? node.totalRamMb ?? 0)} total
                    </div>
                    {masterHardware?.localGpus && masterHardware.localGpus.length > 0 ? (
                      masterHardware.localGpus.map((gpu) => (
                        <div key={gpu.devId} className="text-sky-600 dark:text-sky-400 truncate" title={gpu.name}>
                          {gpu.devId} ({gpu.isDiscrete ? 'dGPU' : 'iGPU'}): {formatMem(gpu.freeMb)} free / {formatMem(gpu.totalMb)}
                        </div>
                      ))
                    ) : (
                      (masterHardware?.vramTotalMb ?? node.vramTotalMb ?? 0) > 0 && (
                        <div className="text-sky-600 dark:text-sky-400">
                          VRAM: {formatMem(masterHardware?.vramFreeMb ?? node.safeVramMb)} free /{' '}
                          {formatMem(masterHardware?.vramTotalMb ?? node.vramTotalMb ?? 0)} total
                        </div>
                      )
                    )}
                  </div>
                )}
                {node.role !== 'Master' && cw && (
                  <div className="text-[10px] font-mono text-[var(--text-secondary)] space-y-0.5 pt-1 border-t border-[var(--border-subtle)]/60">
                    <div>
                      RAM: {formatMem(cw.availableRamMb)} free / {formatMem(cw.totalRamMb)} total
                    </div>
                    {(cw.swapTotalMb ?? 0) >= 512 && (
                      <div className="text-emerald-600 dark:text-emerald-400">
                        RAM-Boost {cw.ramBoostTier || ''}:{' '}
                        {cw.ramBoostEnabled && (cw.ramBoostBonusMb ?? 0) > 0
                          ? `+${formatMem(cw.ramBoostBonusMb ?? 0)} active`
                          : `${formatMem(cw.swapFreeMb ?? 0)} swap free`}
                      </div>
                    )}
                  </div>
                )}
                {overCap && (
                  <div className="text-[10px] font-mono text-rose-500 dark:text-rose-400 pt-0.5">
                    Exceeds safe cap — weights will stream from disk
                  </div>
                )}
              </div>

              {/* Node Telemetry Details */}
              <div className="pt-2 border-t border-[var(--border-subtle)] grid grid-cols-2 gap-2 text-[10px] font-mono text-[var(--text-muted)]">
                <div>
                  <span className="text-[var(--text-muted)] block">Link</span>
                  <span className="text-[var(--text-secondary)] font-medium">{node.linkType}</span>
                </div>
                <div>
                  <span className="text-[var(--text-muted)] block">Sharded</span>
                  <span className="text-[var(--text-secondary)] font-medium">{node.allocatedLayers} Layers</span>
                </div>
                <div>
                  <span className="text-[var(--text-muted)] block">Backend</span>
                  <span className="text-[var(--text-secondary)] font-medium truncate block" title={backendLabel}>
                    {backendLabel}
                  </span>
                </div>
                <div>
                  <span className="text-[var(--text-muted)] block">Load</span>
                  <span className="text-[var(--text-secondary)] font-medium">
                    {cw
                      ? `${Math.round(cw.cpuUsagePct || 0)}% CPU${(cw.gpuUsagePct || 0) > 0 ? ` · ${Math.round(cw.gpuUsagePct || 0)}% GPU` : ''}`
                      : node.role === 'Master'
                        ? `${Math.round(masterHardware?.cpuUsagePct || 0)}% CPU${(masterHardware?.vramTotalMb ?? 0) > 0 ? ` · ${Math.round(masterHardware?.gpuUsagePct || 0)}% GPU` : ''}`
                        : '—'}
                  </span>
                </div>
              </div>
            </div>
          );
        })}
      </div>

      {/* Per-Tensor Inspector Card */}
      <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--surface-1)] overflow-hidden">
        <button
          type="button"
          onClick={() => setExpandedTensorIndex((v) => !v)}
          className="w-full p-3.5 flex items-center justify-between bg-[var(--surface-1)] hover:bg-[var(--surface-2)] transition-colors text-left"
        >
          <div className="flex items-center gap-2 text-xs font-semibold text-[var(--text-primary)] font-mono">
            <Database className="w-4 h-4 text-emerald-500 dark:text-emerald-400" />
            <span>Estimated Tensor Distribution ({inspectedTensors.length} Sample Blocks)</span>
            <span className="px-1.5 py-0.5 rounded-full bg-amber-500/15 border border-amber-500/30 text-[9px] font-bold text-amber-600 dark:text-amber-400">
              ESTIMATE
            </span>
          </div>
          <span className="text-[11px] font-mono text-[var(--text-muted)]">
            {expandedTensorIndex ? 'Collapse ▲' : 'Inspect Tensors ▼'}
          </span>
        </button>

        {expandedTensorIndex && (
          <div className="p-3 overflow-x-auto border-t border-[var(--border-subtle)]">
            <table className="w-full text-left text-[11px] font-mono text-[var(--text-secondary)]">
              <thead className="border-b border-[var(--border-subtle)] text-[var(--text-muted)] uppercase text-[10px]">
                <tr>
                  <th className="pb-2">Tensor Name</th>
                  <th className="pb-2">Shape</th>
                  <th className="pb-2">Quant</th>
                  <th className="pb-2">Size</th>
                  <th className="pb-2">Assigned Node</th>
                  <th className="pb-2">Est. Residency</th>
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
                    <td className="py-2">
                      <span
                        className={`px-1.5 py-0.5 rounded-md text-[9px] font-bold ${
                          t.residency === 'Estimated Flash'
                            ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400 border border-emerald-500/30'
                            : t.residency === 'VRAM'
                              ? 'bg-purple-500/15 text-purple-600 dark:text-purple-400 border border-purple-500/30'
                              : 'bg-blue-500/15 text-blue-600 dark:text-blue-400 border border-blue-500/30'
                        }`}
                      >
                        {t.residency}
                      </span>
                    </td>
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
