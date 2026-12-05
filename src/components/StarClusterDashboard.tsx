import React, { useMemo, useState } from 'react';
import {
  Activity,
  Cpu,
  Gauge,
  Laptop,
  Layers,
  Loader2,
  MessageSquare,
  Network,
  Play,
  RefreshCw,
  Server,
  ShieldAlert,
  Smartphone,
  Sparkles,
  Square,
  Thermometer,
  Zap,
} from 'lucide-react';
import {
  BackendTuningConfig,
  ClusterSimulationConfig,
  ClusterTuningAdvice,
  ConnectedWorkerInfo,
  EngineRuntimeStatus,
  GGUF_MODEL_PRESETS,
  GgufModelPreset,
  LiveHardwareProbe,
  PlannedStarNode,
  StarClusterPlan,
  VmLabProcessInfo,
  VmLabVerificationReport,
} from '../types/starCluster';
import { ResourceWindow } from './ResourceWindow';

interface StarClusterDashboardProps {
  activeModel: GgufModelPreset;
  availableModels?: GgufModelPreset[];
  onSelectModel: (model: GgufModelPreset) => void;
  tuningAdvice?: ClusterTuningAdvice | null;
  plan: StarClusterPlan;
  liveHardware?: LiveHardwareProbe;
  connectedWorkers?: ConnectedWorkerInfo[];
  engineStatus?: EngineRuntimeStatus;
  configDirty?: boolean;
  simulationConfig?: ClusterSimulationConfig;
  vmLabProcesses?: VmLabProcessInfo[];
  lastVmVerificationReport?: VmLabVerificationReport | null;
  onVerifyVmLab?: () => Promise<VmLabVerificationReport | null>;
  onUpdateSimulation?: (patch: Partial<ClusterSimulationConfig>) => Promise<void>;
  onRescanDevices: () => void;
  onOpenModels: () => void;
  onOpenLoadConfig: () => void;
  onOpenChat: () => void;
  onAutoTune?: (patch: Partial<BackendTuningConfig>) => Promise<{ ok: boolean; message: string }>;
  onApplyAndReload?: (spawnLocalBinary: boolean) => Promise<{ ok: boolean; message: string }>;
  onStopEngine?: () => Promise<{ ok: boolean; message: string }>;
}

const SCENARIO_PRESETS: Array<{
  id: ClusterSimulationConfig['scenarioId'];
  label: string;
  subtitle: string;
}> = [
  {
    id: '3vm_baseline_android_linux',
    label: '3-VM Pre-HW Baseline',
    subtitle: 'Master + 1 Linux + 1 Android · Live VMs',
  },
  {
    id: 'flagship_70b_6android_1linux',
    label: '70B Flagship Fleet',
    subtitle: 'Master + 1 Linux + 6 Android · IQ2_XXS',
  },
  {
    id: 'extreme_120b_10android_2linux',
    label: '120B Extreme Fleet',
    subtitle: 'Master + 2 Linux + 10 Android · 34.6 GB',
  },
  {
    id: 'legacy_4gb_rescue',
    label: 'Legacy 4GB GPU Rescue',
    subtitle: 'GTX 1050 Ti 4GB (-nkvo) + 5 Android',
  },
  {
    id: 'crowded_24ghz_stress',
    label: '2.4 GHz Rescue & Stress',
    subtitle: '72B Coder · 8 Android + CSMA/CA -ub 64',
  },
  {
    id: 'live_host',
    label: 'Live Host Only',
    subtitle: 'Disable simulator · local hardware probe',
  },
];

function formatGb(mb: number): string {
  return `${(mb / 1024).toFixed(1)} GB`;
}

function formatProtocolTag(
  protocol: ConnectedWorkerInfo['negotiatedProtocol'] | PlannedStarNode['negotiatedProtocol'] | undefined,
  role: 'Master' | 'Worker'
): string {
  if (role === 'Master') return 'LOCAL IPC';
  if (protocol === 'v10_legacy') return 'V10 LEGACY';
  if (protocol === 'webgpu') return 'WEBGPU';
  if (protocol === 'local_ipc') return 'LOCAL IPC';
  return 'V11 HMAC';
}

export const StarClusterDashboard: React.FC<StarClusterDashboardProps> = ({
  activeModel,
  availableModels,
  onSelectModel,
  tuningAdvice: serverTuningAdvice,
  plan,
  liveHardware,
  connectedWorkers = [],
  engineStatus,
  configDirty = false,
  simulationConfig,
  vmLabProcesses = [],
  lastVmVerificationReport = null,
  onVerifyVmLab,
  onUpdateSimulation,
  onRescanDevices,
  onOpenModels,
  onOpenLoadConfig,
  onOpenChat,
  onAutoTune,
  onApplyAndReload,
  onStopEngine,
}) => {
  const [reloadingEngine, setReloadingEngine] = useState(false);
  const [autoTuning, setAutoTuning] = useState(false);
  const [stoppingEngine, setStoppingEngine] = useState(false);
  const [updatingSim, setUpdatingSim] = useState(false);
  const [verifyingVms, setVerifyingVms] = useState(false);
  const [showVmLabPanel, setShowVmLabPanel] = useState(false);
  const [engineMsg, setEngineMsg] = useState<{ ok: boolean; text: string } | null>(null);

  const tuningAdvice: ClusterTuningAdvice = serverTuningAdvice ?? {
    healthScore: 50,
    summary: 'Waiting for coordinator to report tuning advice',
    items: [],
    autoTunePatch: {},
    workerConfigs: {},
    clusterAdaptiveLoadFactor: 1,
    hasActionableChanges: false,
  };

  const sim: ClusterSimulationConfig = simulationConfig ?? {
    enabled: false,
    scenarioId: 'live_host',
    androidCount: 4,
    linuxWorkerCount: 1,
    transportMix: 'auto_mixed',
    masterGpuProfile: 'auto',
    androidGpuPolicy: 'auto_vulkan_or_neon',
    simulatedTempOffsetC: 0,
  };

  const handleSimChange = async (patch: Partial<ClusterSimulationConfig>) => {
    if (!onUpdateSimulation) return;
    setUpdatingSim(true);
    try {
      await onUpdateSimulation(patch);
    } finally {
      setUpdatingSim(false);
    }
  };

  const handleAutoTuneClick = async () => {
    if (!onAutoTune) return;
    setAutoTuning(true);
    setEngineMsg(null);
    try {
      const res = await onAutoTune(tuningAdvice.autoTunePatch);
      setEngineMsg({ ok: res.ok, text: res.message });
    } finally {
      setAutoTuning(false);
    }
  };

  const modelChoices = useMemo(() => {
    const list = availableModels && availableModels.length > 0 ? availableModels : GGUF_MODEL_PRESETS;
    const exists = list.some((p) => p.id === activeModel.id);
    return exists ? list : [activeModel, ...list];
  }, [availableModels, activeModel]);

  const masterNode = plan.nodes.find((n) => n.role === 'Master') ?? plan.nodes[0];
  const workerNodes: PlannedStarNode[] = plan.nodes.filter((n) => n.role === 'Worker');
  const activeWorkers = workerNodes.filter((n) => !n.pruned && n.allocatedLayers > 0);
  const activeAndroidWorkers = activeWorkers.filter((n) => n.osType === 'android');
  const activeLinuxWorkers = activeWorkers.filter((n) => n.osType !== 'android');

  const vulkanWorkersCount = activeAndroidWorkers.filter(
    (n) => n.accelerationProfile?.tier === 'vulkan_fp16'
  ).length;
  const neonFallbackWorkersCount = activeAndroidWorkers.filter(
    (n) => n.accelerationProfile?.tier === 'cpu_neon_avx_fallback'
  ).length;

  const masterLayers = masterNode?.allocatedLayers ?? 0;
  const linuxLayers = activeLinuxWorkers.reduce((s, n) => s + n.allocatedLayers, 0);
  const androidLayers = activeAndroidWorkers.reduce((s, n) => s + n.allocatedLayers, 0);

  const masterOnlyPct = plan.masterOnlyCoveragePct ?? plan.coveragePct;
  const clusterCoveragePct = plan.coveragePct;

  const isEngineLive = Boolean(engineStatus?.running);
  const engineLastEvent = engineStatus?.lastEvent ?? '';
  const engineFailed =
    !isEngineLive &&
    /exited unexpectedly|failed to become ready|failed to spawn|monitor failed/i.test(
      engineLastEvent
    );
  const engineFailureDetail = (engineStatus?.stderrTail ?? '').trim() || engineLastEvent;

  const handleStartOrReload = async () => {
    if (!onApplyAndReload) {
      onOpenLoadConfig();
      return;
    }
    setReloadingEngine(true);
    setEngineMsg(null);
    try {
      const res = await onApplyAndReload(true);
      setEngineMsg({ ok: res.ok, text: res.message });
    } finally {
      setReloadingEngine(false);
    }
  };

  const handleStop = async () => {
    if (!onStopEngine) return;
    setStoppingEngine(true);
    setEngineMsg(null);
    try {
      const res = await onStopEngine();
      setEngineMsg({ ok: res.ok, text: res.message });
    } finally {
      setStoppingEngine(false);
    }
  };

  return (
    <div className="space-y-4">
      {/* ===================================================================== */}
      {/* 1. 5-KPI MISSION-CONTROL TELEMETRY RIBBON                             */}
      {/* ===================================================================== */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2.5">
        {/* KPI 1: Cluster Memory Pool & PC-vs-Cluster Fit */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3 flex flex-col justify-between">
          <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
            <span className="font-medium uppercase tracking-wider">Cluster Memory Fit</span>
            <Gauge className="w-3.5 h-3.5 text-emerald-500" />
          </div>
          <div className="mt-1.5 flex items-baseline justify-between gap-2 font-mono-num">
            <span className="text-lg font-bold text-[var(--text-primary)]">
              {formatGb(plan.totalSafePoolMb)}
            </span>
            <span
              className={`text-xs font-semibold ${
                plan.fitVerdict === 'Does Not Fit' || (!plan.fitsSafely && (plan.unassignedLayers ?? 0) > 0)
                  ? 'text-rose-600 dark:text-rose-400'
                  : plan.degradedFallback
                    ? 'text-amber-600 dark:text-amber-400'
                    : clusterCoveragePct >= 100
                      ? 'text-emerald-600 dark:text-emerald-400'
                      : 'text-amber-600 dark:text-amber-400'
              }`}
            >
              {plan.fitVerdict === 'Does Not Fit'
                ? `Does Not Fit (${clusterCoveragePct}%)`
                : plan.degradedFallback
                  ? `Degraded (${clusterCoveragePct}%)`
                  : `${clusterCoveragePct}% Fit`}
            </span>
          </div>
          <div className="mt-1 text-[11px] font-mono-num text-[var(--text-muted)]">
            Need {formatGb(plan.neededMb)} · PC Alone {masterOnlyPct}% → Cluster {clusterCoveragePct}%
          </div>
        </div>

        {/* KPI 2: Layer Sharding Split (Master / Linux / Android) */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3 flex flex-col justify-between">
          <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
            <span className="font-medium uppercase tracking-wider">Layer Sharding Split</span>
            <Layers className="w-3.5 h-3.5 text-sky-500" />
          </div>
          <div className="mt-1.5 flex items-baseline justify-between gap-2 font-mono-num">
            <span className="text-lg font-bold text-[var(--text-primary)]">
              {activeModel.layers} Layers
            </span>
            <span className="text-xs text-[var(--text-secondary)]">
              {1 + activeWorkers.length} Nodes
            </span>
          </div>
          <div className="mt-1 text-[11px] font-mono-num text-[var(--text-muted)] truncate">
            PC {masterLayers}L · Linux {linuxLayers}L ({activeLinuxWorkers.length}) · Android {androidLayers}L ({activeAndroidWorkers.length})
          </div>
        </div>

        {/* KPI 3: 4-Tier Hardware Acceleration & Fallback */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3 flex flex-col justify-between">
          <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
            <span className="font-medium uppercase tracking-wider">4-Tier Acceleration</span>
            <Cpu className="w-3.5 h-3.5 text-violet-500" />
          </div>
          <div className="mt-1.5 flex items-baseline justify-between gap-2 font-mono-num">
            <span className="text-sm font-bold text-[var(--text-primary)] truncate">
              {masterNode?.accelerationProfile?.badgeLabel || 'CUDA / Vulkan'}
            </span>
            <span className="text-xs text-[var(--text-secondary)] shrink-0">
              {masterNode?.nglLayers ?? 0}L GPU
            </span>
          </div>
          <div className="mt-1 text-[11px] font-mono-num text-[var(--text-muted)] truncate">
            Android: {vulkanWorkersCount} Vulkan FP16 · {neonFallbackWorkersCount} NEON CPU
            {plan.autoNkvo ? ' · -nkvo' : ''}
          </div>
        </div>

        {/* KPI 4: Multi-Transport Pipeline Handoff Latency */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3 flex flex-col justify-between">
          <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
            <span className="font-medium uppercase tracking-wider">Pipeline Handoff</span>
            <Network className="w-3.5 h-3.5 text-amber-500" />
          </div>
          <div className="mt-1.5 flex items-baseline justify-between gap-2 font-mono-num">
            <span className="text-lg font-bold text-[var(--text-primary)]">
              {(plan.estimatedHandoffMs ?? 0).toFixed(1)} ms/tok
            </span>
            <span className="text-xs text-[var(--text-secondary)]">
              -ub {plan.recommendedUbatchSize ?? 256}
            </span>
          </div>
          <div className="mt-1 text-[11px] font-mono-num text-[var(--text-muted)] truncate">
            {plan.wifi24GhzRescueActive
              ? '2.4 GHz Rescue Active · CSMA/CA guarded'
              : 'Latency-monotonic wired + 5 GHz ring'}
          </div>
        </div>

        {/* KPI 5: Throughput, Context & Thermal Envelope */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3 flex flex-col justify-between">
          <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
            <span className="font-medium uppercase tracking-wider">Throughput &amp; Thermal</span>
            <Thermometer className="w-3.5 h-3.5 text-emerald-500" />
          </div>
          <div className="mt-1.5 flex items-baseline justify-between gap-2 font-mono-num">
            <span className="text-lg font-bold text-emerald-600 dark:text-emerald-400">
              ~{plan.estimatedClusterTokPerSec.toFixed(1)} tok/s
            </span>
            <span className="text-xs text-[var(--text-secondary)]">
              ALF {tuningAdvice.clusterAdaptiveLoadFactor.toFixed(2)}
            </span>
          </div>
          <div className="mt-1 text-[11px] font-mono-num text-[var(--text-muted)] truncate">
            -c {(plan.effectiveContext ?? 4096).toLocaleString()} · KV {plan.kvCacheTotalMb} MB · {plan.overallThermalState}
          </div>
        </div>
      </div>

      {(plan.degradedFallback || engineStatus?.rpcFallbackActive) && (
        <div
          role="status"
          className="rounded-lg border border-amber-500/40 bg-amber-500/10 px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-3 text-xs text-amber-800 dark:text-amber-200"
        >
          <div className="flex items-start gap-2.5 min-w-0">
            <ShieldAlert className="w-4 h-4 text-amber-500 shrink-0 mt-0.5" />
            <div className="min-w-0">
              <span className="font-semibold">
                Degraded Fallback · Master-Only Mode
                {(plan.assignmentEpoch ?? 0) > 0 ? ` (Epoch #${plan.assignmentEpoch})` : ''}
              </span>
              <span className="mx-1.5 opacity-60">·</span>
              <span className="break-words text-amber-900/90 dark:text-amber-100/90">
                {plan.degradedReason ||
                  engineStatus?.rpcFallbackReason ||
                  'Remote RPC worker failed during load or inference; rolled back workers and running locally on Master.'}
              </span>
            </div>
          </div>
          {onApplyAndReload && (
            <button
              type="button"
              disabled={reloadingEngine}
              onClick={handleStartOrReload}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-amber-500/50 bg-white/80 dark:bg-slate-900/80 hover:bg-white dark:hover:bg-slate-900 text-xs font-semibold text-amber-800 dark:text-amber-200 whitespace-nowrap shrink-0 transition-colors disabled:opacity-50"
            >
              {reloadingEngine ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <RefreshCw className="w-3.5 h-3.5" />}
              <span>Retry Distributed Reload</span>
            </button>
          )}
        </div>
      )}

      {((!plan.fitsSafely && (plan.fitVerdict === 'Does Not Fit' || (plan.overflowMb ?? 0) > 0)) ||
        (plan.compatibility?.blockers.length ?? 0) > 0 ||
        (plan.invariantErrors?.length ?? 0) > 0) && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 flex flex-wrap items-start justify-between gap-3 text-xs text-rose-800 dark:text-rose-200"
        >
          <div className="flex items-start gap-2.5 min-w-0">
            <ShieldAlert className="w-4 h-4 text-rose-500 shrink-0 mt-0.5" />
            <div className="min-w-0 space-y-1">
              <div className="font-semibold">
                {plan.compatibility?.blockers.length
                  ? `Compatibility Gate Blocked (${plan.compatibility.blockers.length})`
                  : `Does Not Fit · ${Math.round(plan.overflowMb ?? 0)} MB Memory Deficit`}
              </div>
              {plan.doesNotFitReason && (
                <p className="text-[11px] break-words">{plan.doesNotFitReason}</p>
              )}
              {plan.compatibility?.blockers.map((b) => (
                <p key={`${b.code}-${b.nodeId ?? 'cluster'}`} className="text-[11px] break-words">
                  <strong>{b.title}:</strong> {b.detail}
                </p>
              ))}
            </div>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={onOpenLoadConfig}
              className="px-2.5 py-1.5 rounded-md border border-rose-500/40 bg-white/80 dark:bg-slate-900/80 text-xs font-medium text-rose-700 dark:text-rose-200 whitespace-nowrap"
            >
              Adjust Flags
            </button>
            <button
              type="button"
              onClick={onOpenModels}
              className="px-2.5 py-1.5 rounded-md bg-rose-600 hover:bg-rose-500 text-xs font-semibold text-white whitespace-nowrap"
            >
              Choose Smaller Model
            </button>
          </div>
        </div>
      )}

      {/* ===================================================================== */}
      {/* 2. INTERACTIVE 1-10 ANDROID + LINUX FLEET & 70B-120B SIMULATOR BAR    */}
      {/* ===================================================================== */}
      {onUpdateSimulation && (
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3.5 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="flex items-center gap-2">
                <Server className="w-4 h-4 text-emerald-500" />
                <h3 className="text-xs font-semibold text-[var(--text-primary)] uppercase tracking-wider">
                  Multi-Node Fleet Topology &amp; 70B–120B Sharding Lab (1–10 Android + 0–3 Linux)
                </h3>
                {updatingSim && <Loader2 className="w-3.5 h-3.5 animate-spin text-emerald-500" />}
              </div>
              <p className="text-[11px] text-[var(--text-muted)] mt-0.5">
                Test heterogeneous sharding across USB-C 3.2, Ethernet 1G/2.5G/10G Switch, Thunderbolt 4, 5 GHz Wi-Fi, 2.4 GHz Rescue, Legacy 4 GB GPUs, and ARM NEON CPU fallback.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {onVerifyVmLab && (
                <button
                  type="button"
                  disabled={verifyingVms}
                  onClick={async () => {
                    setVerifyingVms(true);
                    setShowVmLabPanel(true);
                    try {
                      await onVerifyVmLab();
                    } finally {
                      setVerifyingVms(false);
                    }
                  }}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-emerald-500/40 bg-emerald-500/10 hover:bg-emerald-500/20 text-xs font-semibold text-emerald-600 dark:text-emerald-300 transition-colors disabled:opacity-50"
                >
                  {verifyingVms ? (
                    <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  ) : (
                    <Activity className="w-3.5 h-3.5" />
                  )}
                  <span>{verifyingVms ? 'Running 10-Stage VM Gate...' : 'Verify Live VMs (10 Stages)'}</span>
                </button>
              )}
              {(vmLabProcesses.length > 0 || lastVmVerificationReport) && (
                <button
                  type="button"
                  onClick={() => setShowVmLabPanel((v) => !v)}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-xs font-mono-num text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors"
                >
                  <span>
                    {vmLabProcesses.filter((v) => v.role !== 'RogueSpoof').length} Live VMs
                    {lastVmVerificationReport
                      ? ` · ${lastVmVerificationReport.passedStages}/${lastVmVerificationReport.totalStages} PASS`
                      : ''}
                  </span>
                </button>
              )}
              <button
                type="button"
                onClick={onRescanDevices}
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors"
              >
                <RefreshCw className="w-3.5 h-3.5" />
                <span>Probe Hardware</span>
              </button>
            </div>
          </div>

          {/* Scenario Preset Buttons */}
          <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-6 gap-2">
            {SCENARIO_PRESETS.map((preset) => {
              const isSelected = sim.scenarioId === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  disabled={updatingSim}
                  onClick={() => handleSimChange({ scenarioId: preset.id })}
                  className={`text-left p-2.5 rounded-md border transition-colors ${
                    isSelected
                      ? 'border-emerald-500/50 bg-[var(--accent-soft)] text-[var(--text-primary)]'
                      : 'border-[var(--border-subtle)] bg-[var(--surface-2)]/60 hover:bg-[var(--surface-2)] text-[var(--text-secondary)]'
                  }`}
                >
                  <div className="text-xs font-semibold truncate">{preset.label}</div>
                  <div className="text-[10px] font-mono-num text-[var(--text-muted)] truncate mt-0.5">
                    {preset.subtitle}
                  </div>
                </button>
              );
            })}
          </div>

          {/* Fine-Grained Fleet Controls */}
          <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-6 gap-2.5 pt-2 border-t border-[var(--border-subtle)] text-xs">
            {/* Control 1: Android Count (0..10) */}
            <div className="space-y-1">
              <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
                <span>Android Nodes</span>
                <span className="font-mono-num font-semibold text-[var(--text-primary)]">
                  {sim.androidCount} / 10
                </span>
              </div>
              <input
                type="range"
                min={1}
                max={10}
                value={Math.max(1, sim.androidCount)}
                onChange={(e) =>
                  handleSimChange({
                    enabled: true,
                    scenarioId: 'custom',
                    androidCount: Number(e.target.value),
                  })
                }
                className="w-full accent-emerald-500 cursor-pointer"
                aria-label="Android worker count (1 to 10)"
              />
            </div>

            {/* Control 2: Linux Worker Count (0..3) */}
            <div className="space-y-1">
              <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
                <span>Linux Workers</span>
                <span className="font-mono-num font-semibold text-[var(--text-primary)]">
                  {sim.linuxWorkerCount} / 3
                </span>
              </div>
              <div className="grid grid-cols-4 gap-1">
                {[0, 1, 2, 3].map((cnt) => (
                  <button
                    key={cnt}
                    type="button"
                    onClick={() =>
                      handleSimChange({
                        enabled: true,
                        scenarioId: 'custom',
                        linuxWorkerCount: cnt,
                      })
                    }
                    className={`py-1 rounded border font-mono-num text-[11px] ${
                      sim.linuxWorkerCount === cnt
                        ? 'border-emerald-500/50 bg-[var(--accent-soft)] text-[var(--accent)] font-semibold'
                        : 'border-[var(--border-subtle)] bg-[var(--surface-2)] text-[var(--text-muted)]'
                    }`}
                  >
                    {cnt}
                  </button>
                ))}
              </div>
            </div>

            {/* Control 3: Physical Transport Mix */}
            <div className="space-y-1">
              <label className="block text-[11px] text-[var(--text-muted)]">
                Network Transport Mix
              </label>
              <select
                value={sim.transportMix}
                onChange={(e) =>
                  handleSimChange({
                    enabled: true,
                    scenarioId: 'custom',
                    transportMix: e.target.value as ClusterSimulationConfig['transportMix'],
                  })
                }
                className="w-full rounded border border-[var(--border-subtle)] bg-[var(--surface-2)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
              >
                <option value="auto_mixed">Mixed (TB4 + Switch + USB-C + 5G/2.4G)</option>
                <option value="wired_switch_usb">All-Wired (TB4 + 2.5G/1G Switch + USB-C 3.2)</option>
                <option value="wifi_5ghz_mesh">Wireless 5 GHz AC/AX Mesh</option>
                <option value="crowded_24ghz_rescue">Crowded 2.4 GHz Rescue Stress</option>
              </select>
            </div>

            {/* Control 4: Master PC GPU Tier */}
            <div className="space-y-1">
              <label className="block text-[11px] text-[var(--text-muted)]">
                Master PC GPU Tier
              </label>
              <select
                value={sim.masterGpuProfile}
                onChange={(e) =>
                  handleSimChange({
                    enabled: true,
                    scenarioId: 'custom',
                    masterGpuProfile: e.target.value as ClusterSimulationConfig['masterGpuProfile'],
                  })
                }
                className="w-full rounded border border-[var(--border-subtle)] bg-[var(--surface-2)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
              >
                <option value="cuda_12gb">Tier 1: RTX 3060 12GB (CUDA 12.6)</option>
                <option value="legacy_pascal_4gb">Tier 3: Legacy GTX 1050 Ti 4GB (-nkvo)</option>
                <option value="igpu_2gb">Tier 3: Shared Vega/Iris iGPU 2GB</option>
                <option value="cpu_only">Tier 4: CPU-Only AVX2 Fallback</option>
              </select>
            </div>

            {/* Control 5: Android Acceleration Policy */}
            <div className="space-y-1">
              <label className="block text-[11px] text-[var(--text-muted)]">
                Android Acceleration
              </label>
              <select
                value={sim.androidGpuPolicy}
                onChange={(e) =>
                  handleSimChange({
                    enabled: true,
                    scenarioId: 'custom',
                    androidGpuPolicy: e.target.value as ClusterSimulationConfig['androidGpuPolicy'],
                  })
                }
                className="w-full rounded border border-[var(--border-subtle)] bg-[var(--surface-2)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
              >
                <option value="auto_vulkan_or_neon">Auto (Vulkan 1.2+ FP16 → NEON CPU)</option>
                <option value="force_neon_cpu">Force CPU-Only (ARM NEON / ASIMDDP / i8mm)</option>
              </select>
            </div>

            {/* Control 6: Thermal Envelope Stress */}
            <div className="space-y-1">
              <div className="flex items-center justify-between text-[11px] text-[var(--text-muted)]">
                <span>Thermal Offset</span>
                <span className="font-mono-num font-semibold text-[var(--text-primary)]">
                  +{sim.simulatedTempOffsetC}°C
                </span>
              </div>
              <div className="grid grid-cols-3 gap-1">
                {[
                  { label: '+0°C Cool', val: 0 },
                  { label: '+5°C >40°C', val: 5 },
                  { label: '+11°C Hot', val: 11 },
                ].map((opt) => (
                  <button
                    key={opt.val}
                    type="button"
                    onClick={() =>
                      handleSimChange({
                        enabled: true,
                        scenarioId: 'custom',
                        simulatedTempOffsetC: opt.val,
                      })
                    }
                    className={`py-1 rounded border font-mono-num text-[10px] ${
                      sim.simulatedTempOffsetC === opt.val
                        ? 'border-emerald-500/50 bg-[var(--accent-soft)] text-[var(--accent)] font-semibold'
                        : 'border-[var(--border-subtle)] bg-[var(--surface-2)] text-[var(--text-muted)]'
                    }`}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>
          </div>

          {/* Collapsible Live Multi-VM Supervisor & 10-Stage Pre-Hardware Verification Report */}
          {(showVmLabPanel || lastVmVerificationReport) && (
            <div className="pt-3 border-t border-[var(--border-subtle)] space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="font-mono-num font-semibold text-[var(--text-primary)] flex items-center gap-2">
                  <span className="text-emerald-500">●</span>
                  <span>
                    Persistent Multi-VM Process Supervisor ({vmLabProcesses.length} Isolated VMs · TCP GGUF_PROBE_V10 + BWPR)
                  </span>
                </div>
                {lastVmVerificationReport && (
                  <span
                    className={`font-mono-num text-xs font-semibold ${
                      lastVmVerificationReport.overallPassed
                        ? 'text-emerald-600 dark:text-emerald-400'
                        : 'text-rose-600 dark:text-rose-400'
                    }`}
                  >
                    10-Stage Gate: {lastVmVerificationReport.passedStages}/{lastVmVerificationReport.totalStages} PASS · {lastVmVerificationReport.stages.reduce((s, st) => s + st.durationMs, 0)} ms
                  </span>
                )}
              </div>

              {vmLabProcesses.length > 0 && (
                <div className="overflow-x-auto rounded border border-[var(--border-subtle)] bg-[var(--surface-2)]/40">
                  <table className="w-full text-left text-[11px] font-mono-num">
                    <thead className="border-b border-[var(--border-subtle)] text-[10px] uppercase text-[var(--text-muted)]">
                      <tr>
                        <th className="py-1.5 px-2.5">VM ID</th>
                        <th className="py-1.5 px-2.5">OS Role</th>
                        <th className="py-1.5 px-2.5">PID &amp; Isolation</th>
                        <th className="py-1.5 px-2.5">TCP Endpoint</th>
                        <th className="py-1.5 px-2.5">Transport</th>
                        <th className="py-1.5 px-2.5 text-right">v10 Handshake / BWPR</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--border-subtle)]">
                      {vmLabProcesses.map((vm) => (
                        <tr key={vm.id} className="hover:bg-[var(--surface-2)]/70">
                          <td className="py-1.5 px-2.5 font-semibold text-[var(--text-primary)]">
                            {vm.id}
                          </td>
                          <td className="py-1.5 px-2.5 text-[var(--text-secondary)]">
                            {vm.role}
                          </td>
                          <td className="py-1.5 px-2.5 text-[var(--text-muted)]">
                            PID {vm.pid ?? '—'} · {vm.isolationMode}
                          </td>
                          <td className="py-1.5 px-2.5 text-[var(--text-secondary)]">
                            {vm.ip}:{vm.port}
                          </td>
                          <td className="py-1.5 px-2.5 text-[var(--text-secondary)]">
                            {vm.linkType}
                          </td>
                          <td className="py-1.5 px-2.5 text-right">
                            {vm.role === 'RogueSpoof' ? (
                              <span className="text-amber-600 dark:text-amber-400">
                                Spoof Guard (HTTP 502)
                              </span>
                            ) : vm.handshakeVerified ? (
                              <span className="text-emerald-600 dark:text-emerald-400">
                                v10 OK · {vm.measuredRttMs ?? 0}ms · {vm.measuredBwMbps ?? 0} Mbps
                              </span>
                            ) : (
                              <span className="text-rose-500">Unverified</span>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}

              {lastVmVerificationReport && (
                <div className="grid grid-cols-1 md:grid-cols-2 gap-1.5">
                  {lastVmVerificationReport.stages.map((st) => (
                    <div
                      key={st.stage}
                      className={`px-2.5 py-1.5 rounded border text-[11px] font-mono-num flex items-start justify-between gap-2 ${
                        st.status === 'PASS'
                          ? 'border-emerald-500/30 bg-emerald-500/5 text-[var(--text-secondary)]'
                          : 'border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-300'
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="font-semibold text-[var(--text-primary)] truncate">
                          [{st.status} {st.stage}/10] {st.title}
                        </div>
                        <div className="text-[10px] text-[var(--text-muted)] truncate" title={st.detail}>
                          {st.detail}
                        </div>
                      </div>
                      <span className="text-[10px] text-[var(--text-muted)] shrink-0">
                        {st.durationMs}ms
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Alerts for Engine Message & Dirty Config */}
      {engineMsg && (
        <div
          className={`rounded-lg border p-3 text-xs flex items-center justify-between gap-3 ${
            engineMsg.ok
              ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-800 dark:text-emerald-300'
              : 'border-rose-500/40 bg-rose-500/10 text-rose-800 dark:text-rose-300'
          }`}
        >
          <span>{engineMsg.text}</span>
          <button
            type="button"
            onClick={() => setEngineMsg(null)}
            className="text-[11px] underline opacity-75 hover:opacity-100"
          >
            Dismiss
          </button>
        </div>
      )}

      {configDirty && (
        <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs flex items-center justify-between gap-3 text-amber-800 dark:text-amber-300">
          <span>
            Unsaved tuning draft active. Background refresh will preserve your changes until you apply and reload.
          </span>
          <button
            type="button"
            onClick={onOpenLoadConfig}
            className="text-[11px] font-semibold underline opacity-80 hover:opacity-100"
          >
            Review draft
          </button>
        </div>
      )}

      {/* ===================================================================== */}
      {/* 3. ACTIVE MODEL & ENGINE CONTROL HEADER                               */}
      {/* ===================================================================== */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4">
        <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-4">
          <div className="space-y-2 max-w-2xl">
            <div className="text-[11px] font-mono-num text-[var(--text-muted)]">
              {activeModel.architecture} · {activeModel.quant} · {formatGb(activeModel.sizeMb)} weights · {activeModel.layers} layers · {activeModel.totalParamsB}B params
            </div>
            <div>
              <h2 className="text-base font-bold tracking-tight text-[var(--text-primary)]">
                {activeModel.name}
              </h2>
              <p className="text-xs text-[var(--text-muted)] mt-0.5">
                {activeModel.summary || 'Distributed GGUF model sharded across Master PC, Linux, and Android RPC workers.'}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-2 pt-1">
              <select
                id="simple-model-select"
                value={activeModel.id}
                onChange={(e) => {
                  const found = modelChoices.find((m) => m.id === e.target.value);
                  if (found) onSelectModel(found);
                }}
                className="w-full sm:w-auto max-w-full min-w-0 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)]"
              >
                {modelChoices.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name} ({formatGb(m.sizeMb)} · {m.quant})
                  </option>
                ))}
              </select>

              <button
                type="button"
                onClick={onOpenModels}
                className="px-3 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors"
              >
                Models Catalog
              </button>
              <button
                type="button"
                onClick={onOpenLoadConfig}
                className="px-3 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors"
              >
                CLI &amp; Load Flags
              </button>
            </div>
          </div>

          {/* Right Engine Control Box */}
          <div className="flex flex-col justify-between gap-3 shrink-0 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)]/60 p-3.5 sm:min-w-[280px]">
            <div className="space-y-1">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-[var(--text-primary)]">
                  {isEngineLive
                    ? 'Engine Live & Serving'
                    : engineFailed
                      ? 'Engine Failed to Start'
                      : 'Coordinator Plan Ready'}
                </span>
                <span className="text-[11px] font-mono-num text-[var(--text-muted)]">
                  Tier {plan.tierCode} · {plan.fitVerdict}
                </span>
              </div>
              <p className="text-[11px] font-mono-num text-[var(--text-muted)]">
                {isEngineLive
                  ? `http://127.0.0.1:8080 · ~${plan.estimatedClusterTokPerSec} tok/s`
                  : `Pool ${formatGb(plan.totalSafePoolMb)} · Split ${plan.tensorSplitCsv || '100.0'}`}
              </p>
              {engineFailed && (
                <p className="max-w-md text-[11px] text-rose-600 dark:text-rose-400 break-words">
                  {engineFailureDetail.slice(-320)}
                </p>
              )}
            </div>

            <div className="flex items-center gap-2">
              {isEngineLive ? (
                <>
                  <button
                    type="button"
                    onClick={onOpenChat}
                    className="flex-1 inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-md bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold transition-colors"
                  >
                    <MessageSquare className="w-3.5 h-3.5" />
                    Open Chat
                  </button>
                  <button
                    type="button"
                    disabled={stoppingEngine}
                    onClick={handleStop}
                    className="inline-flex items-center justify-center gap-1 px-2.5 py-2 rounded-md border border-rose-500/40 text-rose-600 dark:text-rose-400 hover:bg-rose-500/10 text-xs font-medium transition-colors"
                  >
                    {stoppingEngine ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Square className="w-3 h-3 fill-current" />}
                    Stop
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  disabled={reloadingEngine}
                  onClick={handleStartOrReload}
                  className="w-full inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-md bg-emerald-600 hover:bg-emerald-500 disabled:opacity-60 text-white text-xs font-semibold transition-colors"
                >
                  {reloadingEngine ? (
                    <>
                      <Loader2 className="w-3.5 h-3.5 animate-spin" />
                      Applying Plan...
                    </>
                  ) : (
                    <>
                      <Play className="w-3.5 h-3.5 fill-current" />
                      Apply Plan &amp; Start Engine
                    </>
                  )}
                </button>
              )}
            </div>
          </div>
        </div>
      </div>

      {/* ===================================================================== */}
      {/* 4. DENSE 38PX NODE & 4-TIER HARDWARE FALLBACK MATRIX                  */}
      {/* ===================================================================== */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border-subtle)] flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
              Cluster Node Matrix &amp; 4-Tier Hardware Fallback Status
            </h3>
            <p className="text-[11px] text-[var(--text-muted)]">
              Showing {plan.nodes.length} nodes in latency-monotonic pipeline order · Master → Wired Thunderbolt/Ethernet → USB-C → 5 GHz → 2.4 GHz Rescue
            </p>
          </div>
          <div className="text-[11px] font-mono-num text-[var(--text-muted)]">
            --tensor-split {plan.tensorSplitCsv}
          </div>
        </div>

        <div className="overflow-x-auto">
          <table className="w-full text-left border-collapse text-xs">
            <thead>
              <tr className="border-b border-[var(--border-subtle)] bg-[var(--surface-2)]/60 text-[10px] font-mono-num uppercase tracking-wider text-[var(--text-muted)]">
                <th className="py-2.5 px-3">Node &amp; Role</th>
                <th className="py-2.5 px-3">Acceleration Tier &amp; Fallback</th>
                <th className="py-2.5 px-3">Transport &amp; Endpoint</th>
                <th className="py-2.5 px-3 text-right">RTT / Link</th>
                <th className="py-2.5 px-3 text-right">Residency / Safe Cap</th>
                <th className="py-2.5 px-3 text-right">Layer Slice</th>
                <th className="py-2.5 px-3 text-right">Thermal / Speed</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border-subtle)] font-mono-num">
              {plan.nodes.map((node) => {
                const accel = node.accelerationProfile;
                const cap = Math.max(1, node.safeRamMb + node.safeVramMb);
                const rawPct = Math.round((node.allocatedMb / cap) * 100);
                const isOverCap = node.allocatedMb > cap + 1;
                const usedPct = Math.min(100, Math.max(0, rawPct));
                const isFallback =
                  accel?.tier === 'cpu_neon_avx_fallback' || accel?.tier === 'legacy_gpu_safe';
                const is24Ghz = node.linkType.includes('2.4GHz');
                const cw = connectedWorkers.find((w) => w.nodeId === node.nodeId);
                const loadState = node.loadState ?? cw?.loadState ?? null;
                const negotiatedProto = formatProtocolTag(
                  node.negotiatedProtocol ?? cw?.negotiatedProtocol,
                  node.role
                );
                const bwMeasured = (node.bandwidthMeasured ?? cw?.bandwidthMeasured) !== false;

                return (
                  <tr
                    key={node.nodeId}
                    className={`h-[40px] hover:bg-[var(--surface-2)]/50 transition-colors ${
                      node.pruned ? 'opacity-65' : ''
                    }`}
                  >
                    {/* Column 1: Node & Role */}
                    <td className="py-2 px-3">
                      <div className="flex items-center gap-2">
                        {node.role === 'Master' ? (
                          <Laptop className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
                        ) : node.osType === 'android' ? (
                          <Smartphone className="w-3.5 h-3.5 text-sky-500 shrink-0" />
                        ) : (
                          <Server className="w-3.5 h-3.5 text-violet-500 shrink-0" />
                        )}
                        <div className="min-w-0">
                          <div className="font-sans font-semibold text-xs text-[var(--text-primary)] truncate max-w-[200px]">
                            {node.label}
                          </div>
                          <div className="text-[10px] text-[var(--text-muted)]">
                            <span>{node.role} · {node.osType.toUpperCase()} · {node.physicalCores}C · </span>
                            <span
                              className={
                                negotiatedProto === 'V10 LEGACY'
                                  ? 'text-amber-600 dark:text-amber-400 font-semibold'
                                  : negotiatedProto === 'V11 HMAC'
                                    ? 'text-emerald-600 dark:text-emerald-400 font-medium'
                                    : ''
                              }
                            >
                              {negotiatedProto}
                            </span>
                          </div>
                        </div>
                      </div>
                    </td>

                    {/* Column 2: 4-Tier Acceleration & Fallback */}
                    <td className="py-2 px-3">
                      <div className="text-xs font-medium text-[var(--text-primary)]">
                        {accel?.badgeLabel || node.backendDriver}
                      </div>
                      <div
                        className={`text-[10px] truncate max-w-[250px] ${
                          isFallback
                            ? 'text-amber-600 dark:text-amber-400'
                            : 'text-[var(--text-muted)]'
                        }`}
                        title={accel?.fallbackReason || node.backendDriver}
                      >
                        {accel?.fallbackReason || node.backendDriver}
                      </div>
                    </td>

                    {/* Column 3: Transport & Endpoint */}
                    <td className="py-2 px-3">
                      <div
                        className={`text-xs font-medium ${
                          is24Ghz
                            ? 'text-amber-600 dark:text-amber-400'
                            : 'text-[var(--text-primary)]'
                        }`}
                      >
                        {node.linkType}
                      </div>
                      <div className="text-[10px] text-[var(--text-muted)]">
                        {node.role === 'Master'
                          ? `${node.ip} (Local PCIe)`
                          : `${node.ip}:${node.rpcPort ?? 50052}${node.vmPid ? ` · VM PID ${node.vmPid}` : ''}`}
                      </div>
                    </td>

                    {/* Column 4: RTT / Bandwidth / Hop Handoff */}
                    <td className="py-2 px-3 text-right">
                      <div className="text-xs text-[var(--text-primary)]">
                        {node.role === 'Master' ? '0.1 ms' : `${node.rttMs.toFixed(1)} ms p95`}
                      </div>
                      <div className="text-[10px] text-[var(--text-muted)]">
                        {node.role === 'Master'
                          ? `${node.memBwGbps} GB/s DMA`
                          : `${Math.round(node.bandwidthMbps ?? 0)} Mbps (${bwMeasured ? 'measured' : 'est'}) · +${(node.estimatedHandoffMs ?? 0).toFixed(1)}ms`}
                      </div>
                    </td>

                    {/* Column 5: Residency / Safe Cap */}
                    <td className="py-2 px-3 text-right">
                      <div className={`text-xs ${isOverCap ? 'text-rose-600 dark:text-rose-400 font-semibold' : 'text-[var(--text-primary)]'}`}>
                        {formatGb(node.allocatedMb)} / {formatGb(cap)}
                        {isOverCap ? ` (+${Math.round(node.allocatedMb - cap)} MB over)` : ''}
                      </div>
                      <div className="w-28 ml-auto mt-1 h-1.5 rounded-xs bg-[var(--surface-2)] overflow-hidden">
                        <div
                          className={`h-full ${
                            isOverCap
                              ? 'bg-rose-500'
                              : usedPct > 88
                                ? 'bg-amber-500'
                                : node.role === 'Master'
                                  ? 'bg-emerald-500'
                                  : node.osType === 'android'
                                    ? 'bg-sky-500'
                                    : 'bg-violet-500'
                          }`}
                          style={{ width: `${usedPct}%` }}
                        />
                      </div>
                      {node.role === 'Worker' && loadState && (
                        <div
                          className={`mt-1 text-[10px] truncate max-w-[230px] ml-auto ${
                            loadState.phase === 'failed'
                              ? 'text-rose-600 dark:text-rose-400'
                              : loadState.residentLayersVerified
                                ? 'text-emerald-600 dark:text-emerald-400'
                                : 'text-[var(--text-muted)]'
                          }`}
                          title={loadState.errorDetail ?? undefined}
                        >
                          {loadState.phase.toUpperCase()} · E{loadState.assignmentEpoch} · {Math.round(loadState.residentShardMb)}MB RAM / {Math.round(loadState.diskCacheMb)}MB cache
                          {loadState.residentLayersVerified
                            ? ` · Verified${typeof loadState.computeLatencyMs === 'number' ? ` (${loadState.computeLatencyMs.toFixed(1)}ms)` : ''}`
                            : ''}
                        </div>
                      )}
                    </td>

                    {/* Column 6: Contiguous Layer Slice */}
                    <td className="py-2 px-3 text-right">
                      {node.pruned || node.allocatedLayers === 0 ? (
                        <span className="text-[11px] text-amber-600 dark:text-amber-400">
                          {node.pruned ? 'PRUNED (0L)' : 'STANDBY (0L)'}
                        </span>
                      ) : (
                        <>
                          <div className="text-xs font-semibold text-[var(--text-primary)]">
                            L{node.layerStart}–L{node.layerEnd} ({node.allocatedLayers}L)
                          </div>
                          <div className="text-[10px] text-[var(--text-muted)]">
                            {node.sharePct}% split
                            {node.role === 'Master' && (node.nglLayers ?? 0) > 0
                              ? ` · -ngl ${node.nglLayers}`
                              : ''}
                          </div>
                        </>
                      )}
                    </td>

                    {/* Column 7: Thermal / Speed */}
                    <td className="py-2 px-3 text-right">
                      <div
                        className={`text-xs font-medium ${
                          node.tempC >= 48 && node.osType === 'android'
                            ? 'text-rose-600 dark:text-rose-400'
                            : node.tempC >= 40 && node.osType === 'android'
                              ? 'text-amber-600 dark:text-amber-400'
                              : 'text-[var(--text-primary)]'
                        }`}
                      >
                        {node.tempC.toFixed(1)}°C
                      </div>
                      <div className="text-[10px] text-[var(--text-muted)]">
                        {node.pruned ? node.pruneReason?.slice(0, 26) : `${node.memBwGbps} GB/s`}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>

      {/* ===================================================================== */}
      {/* 5. CLUSTER TUNING ADVISOR & HARDWARE RESOURCE WINDOW                  */}
      {/* ===================================================================== */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
        <div className="lg:col-span-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-2.5">
              <Zap
                className={`w-4 h-4 ${
                  tuningAdvice.hasActionableChanges ? 'text-amber-500' : 'text-emerald-500'
                }`}
              />
              <div>
                <div className="flex items-center gap-2">
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
                    Cluster Tuning Advisor &amp; Thermal Auto-Config
                  </h3>
                  <span className="font-mono-num text-xs text-[var(--text-secondary)]">
                    · Health {tuningAdvice.healthScore}/100 · ALF {tuningAdvice.clusterAdaptiveLoadFactor.toFixed(2)}
                  </span>
                </div>
                <p className="text-[11px] text-[var(--text-muted)] mt-0.5">
                  {tuningAdvice.summary}
                </p>
              </div>
            </div>

            {tuningAdvice.hasActionableChanges && onAutoTune && (
              <button
                type="button"
                disabled={autoTuning}
                onClick={handleAutoTuneClick}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-semibold transition-colors"
              >
                {autoTuning ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                ) : (
                  <Sparkles className="w-3.5 h-3.5" />
                )}
                <span>{engineStatus?.running ? 'Auto-Tune & Reload' : 'Auto-Tune & Apply'}</span>
              </button>
            )}
          </div>

          <div className="grid grid-cols-1 md:grid-cols-2 gap-2.5">
            {tuningAdvice.items.slice(0, 6).map((item) => (
              <div
                key={item.id}
                className={`rounded-md border p-2.5 text-xs space-y-1 ${
                  item.severity === 'critical'
                    ? 'border-rose-500/40 bg-rose-500/5'
                    : item.severity === 'warning'
                      ? 'border-amber-500/40 bg-amber-500/5'
                      : 'border-emerald-500/30 bg-emerald-500/5'
                }`}
              >
                <div className="font-semibold text-[var(--text-primary)] flex items-center gap-1.5">
                  {item.severity === 'critical' ? (
                    <ShieldAlert className="w-3.5 h-3.5 text-rose-500 shrink-0" />
                  ) : (
                    <Activity className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
                  )}
                  <span>{item.title}</span>
                </div>
                <div className="text-[11px] text-[var(--text-secondary)] leading-relaxed">
                  {item.detail}
                </div>
                <div className="text-[11px] font-mono-num text-emerald-700 dark:text-emerald-400">
                  Impact: {item.impact}
                </div>
              </div>
            ))}
          </div>
        </div>

        {/* Right Column: Live Host & Connected Device Probe Window */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-3">
          <div className="flex items-center justify-between">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
              Host &amp; Worker Telemetry
            </h3>
            <span className="text-[11px] font-mono-num text-[var(--text-muted)]">
              {connectedWorkers.length} RPC workers
            </span>
          </div>
          <ResourceWindow hardware={liveHardware} plan={plan} />
        </div>
      </div>
    </div>
  );
};
