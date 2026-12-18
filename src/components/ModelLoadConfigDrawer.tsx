import React, { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  Eye,
  Loader2,
  Play,
  RotateCcw,
  SlidersHorizontal,
  X,
} from 'lucide-react';
import {
  BackendTuningConfig,
  ClusterTuningAdvice,
  ContextLengthOption,
  DraftSpecType,
  EngineRuntimeStatus,
  GgufModelPreset,
  KvCacheQuantOption,
  SpeculativeMode,
  StarClusterPlan,
} from '../types/starCluster';

interface ModelLoadConfigDrawerProps {
  open: boolean;
  model: GgufModelPreset;
  config: BackendTuningConfig;
  plan: StarClusterPlan;
  engineStatus?: EngineRuntimeStatus;
  tuningAdvice?: ClusterTuningAdvice | null;
  configDirty?: boolean;
  onUpdateConfig: (patch: Partial<BackendTuningConfig>) => void;
  onApplyAndReload: (spawnLocalBinary: boolean) => Promise<{ ok: boolean; message: string }>;
  onResetDefaults: () => void;
  onClose: () => void;
  onOpenModels?: () => void;
}

const CONTEXT_OPTIONS: ContextLengthOption[] = [2048, 4096, 8192, 16384, 32768, 65536, 131072];
const KV_OPTIONS: KvCacheQuantOption[] = ['f16', 'q8_0', 'q4_0'];

export const ModelLoadConfigDrawer: React.FC<ModelLoadConfigDrawerProps> = ({
  open,
  model,
  config,
  plan,
  engineStatus,
  tuningAdvice,
  configDirty = false,
  onUpdateConfig,
  onApplyAndReload,
  onResetDefaults,
  onClose,
  onOpenModels,
}) => {
  const [reloading, setReloading] = useState(false);
  const [reloadResult, setReloadResult] = useState<{ ok: boolean; message: string } | null>(null);
  const drawerRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onCloseRef.current();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    const focusTimer = window.setTimeout(() => {
      const container = drawerRef.current;
      if (container && !container.contains(document.activeElement)) {
        container.querySelector<HTMLElement>('button, input, select, textarea')?.focus();
      }
    }, 0);
    return () => {
      document.body.style.overflow = previousOverflow;
      document.removeEventListener('keydown', onKeyDown);
      window.clearTimeout(focusTimer);
    };
  }, [open]);

  if (!open) return null;

  const contextOptions = CONTEXT_OPTIONS.includes(config.contextLength)
    ? CONTEXT_OPTIONS
    : [...CONTEXT_OPTIONS, config.contextLength].sort((a, b) => a - b);

  const handshakeOnlyWorkers = plan.nodes.filter(
    (n) => n.role === 'Worker' && n.rpcNativeReady === false
  );
  const missingLocalFile = !model.isLocal || !model.localPath;
  const effectiveContext = plan.effectiveContext ?? 0;

  const handleReload = async () => {
    setReloading(true);
    setReloadResult(null);
    try {
      const res = await onApplyAndReload(true);
      setReloadResult(res);
    } finally {
      setReloading(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-slate-950/50 backdrop-blur-[2px]"
      role="dialog"
      aria-modal="true"
      aria-label="Advanced Model Load Config and Reload"
    >
      <div
        ref={drawerRef}
        className="w-full max-w-xl h-full bg-white dark:bg-[#0E1525] border-l border-slate-200 dark:border-slate-800 flex flex-col"
      >
        {/* Drawer Header */}
        <div className="px-5 py-4 border-b border-slate-200 dark:border-slate-800 flex items-center justify-between gap-3">
          <div>
            <p className="text-xs font-medium text-emerald-700 dark:text-emerald-400 flex items-center gap-1.5">
              <SlidersHorizontal className="w-3.5 h-3.5" />
              Model Load Config & Hot-Reload
            </p>
            <h2 className="text-base font-semibold text-slate-900 dark:text-slate-100 mt-0.5 flex items-center gap-2">
              {model.name}
              {configDirty && (
                <span className="text-[10px] font-semibold uppercase tracking-wide px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-700 dark:text-amber-300 border border-amber-500/30">
                  Unsaved draft
                </span>
              )}
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close model load config"
            className="p-1.5 rounded-lg text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100 hover:bg-slate-100 dark:hover:bg-slate-800"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Drawer Body */}
        <div className="flex-1 overflow-y-auto p-5 space-y-5 text-xs">
          {/* Auto-detected GGUF Model Card */}
          <div className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-[#111827] p-3.5 space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="font-semibold text-slate-900 dark:text-slate-100">
                GGUF Model-Card Inspection
              </span>
              <span className="font-mono-num text-emerald-700 dark:text-emerald-400">
                {model.architecture} · {model.quant}
              </span>
            </div>
            <div className="grid grid-cols-2 gap-x-4 gap-y-1 font-mono-num text-slate-600 dark:text-slate-400">
              <span>Layers: {model.layers}</span>
              <span>Params: {model.activeParamsB}B / {model.totalParamsB}B</span>
              <span>Vocab Hash: {model.vocabHash ? model.vocabHash.slice(0, 10) : 'auto'}</span>
              <span>Template: {model.hasChatTemplate !== false ? 'Jinja ready' : 'Default'}</span>
            </div>
            {(plan.masterMmprojPath || config.mmprojPath) && (
              <p className="pt-1 text-emerald-700 dark:text-emerald-400 flex items-center gap-1.5 font-mono-num">
                <Eye className="w-3.5 h-3.5 shrink-0" />
                Master-pinned --mmproj: {config.mmprojPath || plan.masterMmprojPath}
              </p>
            )}
          </div>

          {/* Compatibility & Fit Gate */}
          {(plan.degradedFallback || engineStatus?.rpcFallbackActive) && (
            <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-amber-800 dark:text-amber-300 flex items-start gap-2">
              <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
              <div className="space-y-0.5 min-w-0">
                <div className="font-semibold">
                  Degraded Fallback · Master-Only Mode
                </div>
                <p className="text-[11px] break-words">
                  {plan.degradedReason ||
                    engineStatus?.rpcFallbackReason ||
                    'Remote worker load failed; running locally on Master.'}
                </p>
              </div>
            </div>
          )}

          {(!plan.fitsSafely || plan.fitVerdict === 'Does Not Fit' || (plan.overflowMb ?? 0) > 0) && (
            <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 p-3 text-rose-800 dark:text-rose-300 flex items-start gap-2">
              <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
              <div className="space-y-0.5 min-w-0">
                <div className="font-semibold">
                  Does Not Fit · {Math.round(plan.overflowMb ?? 0)} MB Deficit
                  {(plan.unassignedLayers ?? 0) > 0 ? ` (${plan.unassignedLayers} unassigned layers)` : ''}
                </div>
                <p className="text-[11px] break-words">
                  {plan.doesNotFitReason ||
                    `Required ${Math.round(plan.neededMb)} MB exceeds safe pool ${Math.round(plan.totalSafePoolMb)} MB.`}
                </p>
              </div>
            </div>
          )}

          {plan.compatibility && plan.compatibility.blockers.length > 0 && (
            <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 p-3 text-rose-800 dark:text-rose-300 space-y-1.5">
              <div className="font-semibold flex items-center gap-1.5">
                <AlertTriangle className="w-4 h-4 shrink-0" />
                <span>Compatibility Blockers ({plan.compatibility.blockers.length})</span>
              </div>
              <ul className="space-y-1 text-[11px] list-disc pl-4">
                {plan.compatibility.blockers.map((b) => (
                  <li key={`${b.code}-${b.nodeId ?? 'cluster'}`}>
                    <strong>{b.title}:</strong> {b.detail}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {(() => {
            const advice = tuningAdvice;
            if (!advice?.hasActionableChanges) return null;
            return (
              <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-semibold text-amber-800 dark:text-amber-300 flex items-center gap-1.5">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
                    Tuning Advisor (Score {advice.healthScore}/100)
                  </span>
                  <button
                    type="button"
                    onClick={() => onUpdateConfig(advice.autoTunePatch)}
                    className="px-2.5 py-1 rounded-md bg-emerald-600 hover:bg-emerald-500 text-white font-semibold text-[11px] transition-colors"
                  >
                    Stage Optimal Flags
                  </button>
                </div>
                <ul className="space-y-1 text-[11px] text-amber-900 dark:text-amber-200/90">
                  {advice.items
                    .filter((i) => i.severity !== 'optimal')
                    .map((item) => (
                      <li key={item.id}>
                        <strong>{item.title}</strong> — {item.impact}
                      </li>
                    ))}
                </ul>
              </div>
            );
          })()}

          {/* llama-server Binary Path & Worker Offload Readiness */}
            {missingLocalFile && (
              <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-800 dark:text-amber-300 flex items-start gap-2">
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
                <span className="flex-1">
                  This model has no server-local file path. Choose a scanned GGUF or enter its full
                  server-side path in Models Hub.
                  {onOpenModels && (
                    <button
                      type="button"
                      onClick={() => {
                        onClose();
                        onOpenModels();
                      }}
                      className="mt-2 block px-2.5 py-1 rounded-md border border-amber-500/40 text-[11px] font-medium hover:bg-amber-500/10"
                    >
                      Open Models Hub
                    </button>
                  )}
                </span>
              </div>
            )}

            {handshakeOnlyWorkers.length > 0 && (
              <div className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-2.5 text-amber-800 dark:text-amber-300 flex items-start gap-2">
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
                <span>
                  {handshakeOnlyWorkers.map((w) => w.label).join(', ')} is connected but not native-RPC
                  ready (handshake: {handshakeOnlyWorkers.some((w) => w.handshakeVerified) ? 'verified' : 'unverified'}).
                  No layers will be assigned until ggml RPC opcode dispatch is available on its configured port.
                </span>
              </div>
            )}

          {/* Context Length & KV Cache */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                Context Length (-c)
              </span>
              <select
                value={config.contextLength}
                onChange={(e) =>
                  onUpdateConfig({ contextLength: Number(e.target.value) as ContextLengthOption })
                }
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 font-mono-num text-slate-900 dark:text-slate-100"
              >
                {contextOptions.map((ctx) => (
                  <option key={ctx} value={ctx}>
                    {ctx.toLocaleString()} tokens
                  </option>
                ))}
              </select>
              {effectiveContext > 0 && effectiveContext !== config.contextLength && (
                <span className="text-[11px] text-amber-700 dark:text-amber-400 block pt-0.5">
                  Effective after reload: {effectiveContext.toLocaleString()} tokens
                  (memory-fit clamp)
                </span>
              )}
            </label>

            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                KV Cache Quant (-ctk / -ctv)
              </span>
              <select
                value={config.kvCacheQuant}
                onChange={(e) =>
                  onUpdateConfig({ kvCacheQuant: e.target.value as KvCacheQuantOption })
                }
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 font-mono-num text-slate-900 dark:text-slate-100"
              >
                {KV_OPTIONS.map((q) => (
                  <option key={q} value={q}>
                    {q.toUpperCase()}
                  </option>
                ))}
              </select>
            </label>
          </div>

          {/* GPU Offload & Manual Tensor Split */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                GPU Offload Layers (-ngl)
              </span>
              <input
                type="number"
                min={0}
                max={model.layers}
                placeholder={`Auto (${plan.nodes[0]?.nglLayers ?? 0})`}
                value={config.gpuOffloadLayers ?? ''}
                onChange={(e) =>
                  onUpdateConfig({
                    gpuOffloadLayers: e.target.value === '' ? null : Number(e.target.value),
                  })
                }
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 font-mono-num text-slate-900 dark:text-slate-100"
              />
              <span className="text-[11px] text-slate-500 dark:text-slate-400 block pt-0.5">
                Safe VRAM Cap: {plan.nodes[0]?.nglLayers ?? 8}L max (prevents Windows WDDM Shared Memory spill)
              </span>
            </label>

            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                Manual --tensor-split (optional)
              </span>
              <input
                type="text"
                placeholder={`Auto (${plan.tensorSplitCsv || '100.0'})`}
                value={config.manualTensorSplit ?? ''}
                onChange={(e) => onUpdateConfig({ manualTensorSplit: e.target.value })}
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>
          </div>

          {/* Speculative Decoding */}
          <div className="space-y-3 pt-2 border-t border-slate-200 dark:border-slate-800">
            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                Speculative Decoding Mode
              </span>
              <select
                value={config.speculativeMode ?? 'off'}
                onChange={(e) =>
                  onUpdateConfig({ speculativeMode: e.target.value as SpeculativeMode })
                }
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 text-slate-900 dark:text-slate-100"
              >
                <option value="off">Off</option>
                <option value="native_mtp">Native MTP (NextN)</option>
                <option value="prompt_lookup">Pure-Rust Prompt Lookup (N-gram)</option>
                <option value="external_draft">External Draft Model (--model-draft + Vocab Check)</option>
              </select>
            </label>

            {config.speculativeMode === 'external_draft' && (
              <div className="space-y-3">
                <label className="space-y-1 block">
                  <span className="text-slate-600 dark:text-slate-400">Draft GGUF Path</span>
                  <input
                    type="text"
                    placeholder="./models/qwen2.5-0.5b-draft.gguf"
                    value={config.draftModelPath ?? ''}
                    onChange={(e) => onUpdateConfig({ draftModelPath: e.target.value })}
                    className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                  />
                </label>
                {(model.suggestedDrafts?.length ?? 0) > 0 && (
                  <div className="flex flex-wrap gap-2" aria-label="Compatible draft suggestions">
                    {model.suggestedDrafts!.map((draftPath) => (
                      <button
                        key={draftPath}
                        type="button"
                        onClick={() =>
                          onUpdateConfig({
                            speculativeMode: 'external_draft',
                            draftModelPath: draftPath,
                            draftSpecType: 'auto',
                          })
                        }
                        className="rounded-full border border-emerald-300 dark:border-emerald-800 px-2.5 py-1 text-[11px] text-emerald-700 dark:text-emerald-300 hover:bg-emerald-50 dark:hover:bg-emerald-950/40"
                        title={draftPath}
                      >
                        {draftPath.split(/[\\/]/).pop()}
                      </button>
                    ))}
                  </div>
                )}
                <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                  <label className="space-y-1 block">
                    <span className="text-slate-600 dark:text-slate-400">Draft Algorithm</span>
                    <select
                      value={config.draftSpecType ?? 'auto'}
                      onChange={(e) => onUpdateConfig({ draftSpecType: e.target.value as DraftSpecType })}
                      className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 text-slate-900 dark:text-slate-100"
                    >
                      <option value="auto">Auto (detect DFlash)</option>
                      <option value="draft-dflash">draft-dflash</option>
                      <option value="draft-simple">draft-simple</option>
                    </select>
                  </label>
                  <label className="space-y-1 block">
                    <span className="text-slate-600 dark:text-slate-400">--spec-draft-n-max</span>
                    <input
                      type="number"
                      min={1}
                      max={32}
                      value={config.draftMaxTokens ?? 8}
                      onChange={(e) => onUpdateConfig({ draftMaxTokens: Number(e.target.value) })}
                      className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                    />
                  </label>
                  <label className="space-y-1 block">
                    <span className="text-slate-600 dark:text-slate-400">--spec-draft-p-min</span>
                    <input
                      type="number"
                      min={0.05}
                      max={0.95}
                      step={0.05}
                      placeholder="Server default"
                      value={config.specDraftPMin ?? ''}
                      onChange={(e) =>
                        onUpdateConfig({ specDraftPMin: e.target.value === '' ? null : Number(e.target.value) })
                      }
                      className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                    />
                  </label>
                </div>
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 items-end">
              <label className="flex items-center gap-2.5 px-3 py-2 rounded-lg border border-slate-200 dark:border-slate-800 cursor-pointer">
                <input
                  type="checkbox"
                  checked={config.specStackNgramMod === true}
                  onChange={(e) => onUpdateConfig({ specStackNgramMod: e.target.checked })}
                  className="rounded border-slate-300 text-emerald-600 focus:ring-emerald-500"
                />
                <span className="text-slate-700 dark:text-slate-200">Stack N-gram Lookup (ngram-mod)</span>
              </label>
              {(config.specStackNgramMod || config.speculativeMode === 'prompt_lookup') && (
                <label className="space-y-1 block">
                  <span className="text-slate-600 dark:text-slate-400">--spec-ngram-mod-n-match</span>
                  <input
                    type="number"
                    min={1}
                    max={1024}
                    placeholder="Server default"
                    value={config.specNgramModNMatch ?? ''}
                    onChange={(e) =>
                      onUpdateConfig({
                        specNgramModNMatch: e.target.value === '' ? null : Number(e.target.value),
                      })
                    }
                    className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                  />
                </label>
              )}
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <label className="space-y-1 block">
                <span className="text-slate-600 dark:text-slate-400">
                  NVMe Lazy Engram Mode (-lzm)
                </span>
                <select
                  value={config.lazyMode ?? 'auto'}
                  onChange={(e) =>
                    onUpdateConfig({ lazyMode: e.target.value as 'on' | 'auto' | 'off' })
                  }
                  className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 text-slate-900 dark:text-slate-100"
                >
                  <option value="on">On (Stream PLE from NVMe via mmap)</option>
                  <option value="auto">Auto (&gt;4 GiB lazy tensors)</option>
                  <option value="off">Off (Pin in host RAM)</option>
                </select>
              </label>
              <label className="space-y-1 block">
                <span className="text-slate-600 dark:text-slate-400">
                  Strata MoE VRAM Cache (--moe-cache-mib)
                </span>
                <input
                  type="number"
                  min={0}
                  max={8192}
                  step={128}
                  placeholder="Auto (0 on <=4GB GPUs)"
                  value={config.moeCacheMib ?? ''}
                  onChange={(e) =>
                    onUpdateConfig({
                      moeCacheMib: e.target.value === '' ? null : Number(e.target.value),
                    })
                  }
                  className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                />
              </label>
            </div>
          </div>

          {/* LoRA Adapters */}
          <div className="space-y-3 pt-2 border-t border-slate-200 dark:border-slate-800">
            <div className="flex items-center justify-between gap-3">
              <div>
                <span className="font-medium text-slate-700 dark:text-slate-300 block">LoRA Adapters</span>
                <span className="text-[11px] text-slate-500 dark:text-slate-400">
                  Applied at model load. Paths cannot contain commas; scaled paths also cannot contain ':'.
                </span>
              </div>
              <button
                type="button"
                onClick={() =>
                  onUpdateConfig({
                    loraAdapters: [...(config.loraAdapters ?? []), { path: '', scale: 1 }],
                  })
                }
                className="shrink-0 rounded-lg border border-slate-200 dark:border-slate-700 px-2.5 py-1.5 text-[11px] text-slate-700 dark:text-slate-200 hover:bg-slate-50 dark:hover:bg-slate-800"
              >
                Add adapter
              </button>
            </div>
            {(config.loraAdapters ?? []).map((adapter, index) => (
              <div key={index} className="grid grid-cols-1 sm:grid-cols-[1fr_110px_36px] gap-2 items-end">
                <label className="space-y-1 block">
                  <span className="text-slate-600 dark:text-slate-400">Adapter GGUF Path</span>
                  <input
                    type="text"
                    placeholder="./models/adapter.gguf"
                    value={adapter.path}
                    onChange={(e) => {
                      const loraAdapters = [...(config.loraAdapters ?? [])];
                      loraAdapters[index] = { ...adapter, path: e.target.value };
                      onUpdateConfig({ loraAdapters });
                    }}
                    className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                  />
                </label>
                <label className="space-y-1 block">
                  <span className="text-slate-600 dark:text-slate-400">Scale</span>
                  <input
                    type="number"
                    min={0.01}
                    step={0.05}
                    value={adapter.scale}
                    onChange={(e) => {
                      const loraAdapters = [...(config.loraAdapters ?? [])];
                      loraAdapters[index] = { ...adapter, scale: Number(e.target.value) };
                      onUpdateConfig({ loraAdapters });
                    }}
                    className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
                  />
                </label>
                <button
                  type="button"
                  aria-label={`Remove LoRA adapter ${index + 1}`}
                  onClick={() =>
                    onUpdateConfig({
                      loraAdapters: (config.loraAdapters ?? []).filter((_, i) => i !== index),
                    })
                  }
                  className="h-[34px] rounded-lg border border-slate-200 dark:border-slate-700 text-slate-500 hover:bg-slate-50 dark:hover:bg-slate-800"
                >
                  <X className="h-4 w-4 mx-auto" />
                </button>
              </div>
            ))}
          </div>

          {/* Long-Agent & Vision Paths */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 pt-2 border-t border-slate-200 dark:border-slate-800">
            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                Vision Projector (--mmproj, Master-pinned)
              </span>
              <input
                type="text"
                placeholder="Auto-detected *mmproj*.gguf"
                value={config.mmprojPath ?? ''}
                onChange={(e) => onUpdateConfig({ mmprojPath: e.target.value })}
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>

            <label className="space-y-1.5 block">
              <span className="font-medium text-slate-700 dark:text-slate-300">
                Persistent KV Prefix Cache (--slot-save-path)
              </span>
              <input
                type="text"
                placeholder="./.silica-kv-cache"
                value={config.slotSavePath ?? './.silica-kv-cache'}
                onChange={(e) => onUpdateConfig({ slotSavePath: e.target.value })}
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>
          </div>

          {/* Threads, Batch, UBatch, Prefix Cache */}
          <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
            <label className="space-y-1 block">
              <span className="text-slate-600 dark:text-slate-400">Threads (-t)</span>
              <input
                type="number"
                min={1}
                max={64}
                placeholder="Auto"
                value={config.threads ?? ''}
                onChange={(e) =>
                  onUpdateConfig({ threads: e.target.value === '' ? null : Number(e.target.value) })
                }
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-2.5 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>
            <label className="space-y-1 block">
              <span className="text-slate-600 dark:text-slate-400">Batch (-b)</span>
              <input
                type="number"
                min={128}
                max={4096}
                step={128}
                value={config.batchSize ?? 1024}
                onChange={(e) => onUpdateConfig({ batchSize: Number(e.target.value) })}
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-2.5 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>
            <label className="space-y-1 block">
              <span className="text-slate-600 dark:text-slate-400">UBatch (-ub)</span>
              <input
                type="number"
                min={16}
                max={1024}
                step={16}
                value={config.ubatchSize ?? 256}
                onChange={(e) => onUpdateConfig({ ubatchSize: Number(e.target.value) })}
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-2.5 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>
            <label className="space-y-1 block">
              <span className="text-slate-600 dark:text-slate-400">--cache-reuse</span>
              <input
                type="number"
                min={0}
                max={2048}
                step={64}
                value={config.cacheReuse ?? 256}
                onChange={(e) => onUpdateConfig({ cacheReuse: Number(e.target.value) })}
                className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-2.5 py-1.5 font-mono-num text-slate-900 dark:text-slate-100"
              />
            </label>
          </div>

          {/* Runtime Feature Checkboxes */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 pt-2 border-t border-slate-200 dark:border-slate-800">
            {[
              {
                label: 'FlashAttention (-fa on)',
                checked: config.enableFlashAttn,
                onChange: (v: boolean) => onUpdateConfig({ enableFlashAttn: v }),
              },
              {
                label: 'Disable Thinking (--reasoning-budget 0)',
                checked: config.reasoningMode === 'off',
                onChange: (v: boolean) => onUpdateConfig({ reasoningMode: v ? 'off' : 'auto' }),
              },
              {
                label: 'Jinja Tool Calling (--jinja)',
                checked: config.enableJinja !== false,
                onChange: (v: boolean) => onUpdateConfig({ enableJinja: v }),
              },
              {
                label: 'Continuous Batching (--cont-batching)',
                checked: config.contBatching !== false,
                onChange: (v: boolean) => onUpdateConfig({ contBatching: v }),
              },
              {
                label: 'Unified KV Buffer (--kv-unified)',
                checked: config.kvUnified !== false,
                onChange: (v: boolean) => onUpdateConfig({ kvUnified: v }),
              },
              {
                label: 'CPU KV Offload (-nkvo · auto on <=4GB)',
                checked: config.noKvOffload ?? plan.autoNkvo,
                onChange: (v: boolean) => onUpdateConfig({ noKvOffload: v }),
              },
              {
                label: 'MoE Experts on CPU (-ot .ffn_.*_exps.=CPU)',
                checked: config.moeCpuOffload,
                onChange: (v: boolean) => onUpdateConfig({ moeCpuOffload: v }),
              },
              ...(model.architecture === 'MoE'
                ? [
                    {
                      label: 'Low-VRAM GPU Assist (partial -ngl, experts stay on CPU)',
                      checked: config.gpuAssist === true,
                      onChange: (v: boolean) => onUpdateConfig({ gpuAssist: v }),
                    },
                  ]
                : []),
              {
                label: `Disable mmap (-lm none · auto ${plan.useNoMmap ? 'ON >=1.15x' : 'OFF <1.15x'})`,
                checked: config.forceNoMmap ?? plan.useNoMmap,
                onChange: (v: boolean) => onUpdateConfig({ forceNoMmap: v }),
              },
            ].map((item) => (
              <label
                key={item.label}
                className="flex items-center gap-2.5 px-3 py-2 rounded-lg border border-slate-200 dark:border-slate-800 cursor-pointer hover:bg-slate-50 dark:hover:bg-slate-800/50"
              >
                <input
                  type="checkbox"
                  checked={item.checked}
                  onChange={(e) => item.onChange(e.target.checked)}
                  className="rounded border-slate-300 text-emerald-600 focus:ring-emerald-500"
                />
                <span className="text-slate-700 dark:text-slate-200">{item.label}</span>
              </label>
            ))}
          </div>

          {/* Generated Verified Stock CLI Preview */}
          <div className="space-y-1.5">
            <span className="font-medium text-slate-700 dark:text-slate-300">
              Applied plan flags (last reload)
            </span>
            <pre className="p-3 rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-[#090D16] font-mono-num text-[11px] text-slate-700 dark:text-slate-300 overflow-x-auto whitespace-pre-wrap break-all">
              llama-server {(engineStatus?.cliArgs?.length ? engineStatus.cliArgs : plan.cliArgs).join(' ')}
            </pre>
            {configDirty && (
              <span className="text-[11px] text-amber-700 dark:text-amber-400 block">
                Draft changes are not reflected above until you apply and reload.
              </span>
            )}
          </div>
        </div>

        {reloadResult && (
          <div className="px-5 py-2.5 border-t border-slate-200 dark:border-slate-800 bg-slate-50/70 dark:bg-[#0B1120]">
            <div
              role={reloadResult.ok ? 'status' : 'alert'}
              className={`rounded-lg border p-3 text-xs flex items-start gap-2 ${
                reloadResult.ok
                  ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-800 dark:text-emerald-300'
                  : 'border-rose-500/40 bg-rose-500/10 text-rose-800 dark:text-rose-300'
              }`}
            >
              {reloadResult.ok ? (
                <CheckCircle2 className="w-4 h-4 shrink-0 mt-0.5" />
              ) : (
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
              )}
              <span className="break-words">{reloadResult.message}</span>
            </div>
          </div>
        )}

        {/* Footer Actions */}
        <div className="px-5 py-3.5 border-t border-slate-200 dark:border-slate-800 flex items-center justify-between gap-3">
          <button
            type="button"
            onClick={onResetDefaults}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg border border-slate-200 dark:border-slate-700 text-xs font-medium text-slate-600 dark:text-slate-300 hover:bg-slate-50 dark:hover:bg-slate-800"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            Auto-Optimal Defaults
          </button>
          <button
            type="button"
            disabled={reloading || missingLocalFile}
            onClick={handleReload}
            className="inline-flex items-center gap-2 px-4 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-60 text-white text-xs font-semibold transition-colors"
          >
            {reloading ? (
              <>
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
                Draining & Reloading...
              </>
            ) : (
              <>
                <Play className="w-3.5 h-3.5" />
                Apply & Reload Model
              </>
            )}
          </button>
        </div>

        {reloading && (engineStatus?.reloadProgressPct ?? 0) > 0 && (
          <div className="px-5 pb-4">
            <div className="h-1.5 rounded-full bg-slate-200 dark:bg-slate-800 overflow-hidden">
              <div
                className="h-full bg-emerald-500 transition-all"
                style={{ width: `${Math.min(100, engineStatus?.reloadProgressPct ?? 0)}%` }}
              />
            </div>
            <p className="mt-1 text-[11px] font-mono-num text-slate-500 dark:text-slate-400">
              {Math.round(engineStatus?.reloadProgressPct ?? 0)}% · {engineStatus?.lastEvent}
            </p>
          </div>
        )}
      </div>
    </div>
  );
};
