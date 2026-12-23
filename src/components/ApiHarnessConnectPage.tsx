import { apiFetch, getApiToken } from '../service/apiAuth';
import React, { useEffect, useMemo, useState } from 'react';
import {
  Activity,
  Check,
  Code2,
  Copy,
  Cpu,
  Eye,
  EyeOff,
  Loader2,
  Network,
  Play,
  QrCode,
  RefreshCw,
  Sliders,
  Sparkles,
  Terminal,
} from 'lucide-react';
import {
  BackendTuningConfig,
  ClusterNetworkAuditReport,
  ClusterTuningAdvice,
  ContextLengthOption,
  EngineRuntimeStatus,
  GgufModelPreset,
  LiveHardwareProbe,
  StarClusterPlan,
  WifiDirectQrPayload,
} from '../types/starCluster';
import { estimateKvCacheMb } from '../domain/backendTuner';

interface ApiHarnessConnectPageProps {
  activeModel: GgufModelPreset;
  liveHardware?: LiveHardwareProbe;
  engineStatus?: EngineRuntimeStatus;
  plan?: StarClusterPlan;
  tuningConfig?: BackendTuningConfig;
  tuningAdvice?: ClusterTuningAdvice | null;
  onAutoTune?: (patch: Partial<BackendTuningConfig>) => Promise<{ ok: boolean; message: string }>;
}

const CODING_CONTEXT_TIERS: Array<{
  tokens: ContextLengthOption;
  label: string;
  useCase: string;
  kvQuant: BackendTuningConfig['kvCacheQuant'];
}> = [
  {
    tokens: 8192,
    label: '8K Fast Edit',
    useCase: 'Single-file inline autocomplete & FIM (<250ms TTFT)',
    kvQuant: 'q8_0',
  },
  {
    tokens: 16384,
    label: '16K Standard Repo',
    useCase: 'Multi-file PR review, unit test generation & Aider diffs',
    kvQuant: 'q8_0',
  },
  {
    tokens: 32768,
    label: '32K Multi-File Agent',
    useCase: 'Cline / Continue autonomous tool-calling across 15+ files',
    kvQuant: 'q8_0',
  },
  {
    tokens: 65536,
    label: '64K Monorepo Refactor',
    useCase: 'Deep architectural refactor with Q4_0 KV cache compression',
    kvQuant: 'q4_0',
  },
];

export const ApiHarnessConnectPage: React.FC<ApiHarnessConnectPageProps> = ({
  activeModel,
  liveHardware,
  engineStatus,
  plan,
  tuningConfig,
  onAutoTune,
}) => {
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [showApiToken, setShowApiToken] = useState(false);
  const [probeResult, setProbeResult] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);
  const [networkAudit, setNetworkAudit] = useState<ClusterNetworkAuditReport | null>(null);
  const [loadingAudit, setLoadingAudit] = useState(false);
  const [selectedCtxTier, setSelectedCtxTier] = useState<ContextLengthOption>(
    (tuningConfig?.contextLength || activeModel.contextLengthDefault || 16384) as ContextLengthOption
  );
  const [selectedKvQuant, setSelectedKvQuant] = useState<BackendTuningConfig['kvCacheQuant']>(
    tuningConfig?.kvCacheQuant || 'q8_0'
  );
  const [applyingProfile, setApplyingProfile] = useState(false);
  const [profileMsg, setProfileMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [diagnostics, setDiagnostics] = useState<{ benchmarks: number; history: number }>({
    benchmarks: 0,
    history: 0,
  });
  const [pairingQr, setPairingQr] = useState<WifiDirectQrPayload | null>(null);
  const [loadingQr, setLoadingQr] = useState(false);
  const [qrError, setQrError] = useState<string | null>(null);
  const [nowEpochS, setNowEpochS] = useState(() => Math.floor(Date.now() / 1000));

  const fetchPairingQr = async () => {
    setLoadingQr(true);
    setQrError(null);
    try {
      const res = await apiFetch('/api/network/wifi-direct/qr');
      if (!res.ok) {
        setQrError(`Failed to generate pairing QR (HTTP ${res.status}).`);
        return;
      }
      const data = (await res.json()) as { qr?: WifiDirectQrPayload; error?: string };
      if (!data.qr) {
        setQrError(data.error || 'Coordinator returned an empty pairing QR response.');
        return;
      }
      setPairingQr(data.qr);
    } catch (err) {
      setQrError(err instanceof Error ? err.message : 'Unable to reach coordinator for pairing QR.');
    } finally {
      setLoadingQr(false);
    }
  };

  useEffect(() => {
    void fetchPairingQr();
  }, []);

  useEffect(() => {
    if (!pairingQr?.expiresAtEpochS) return;
    const id = window.setInterval(() => setNowEpochS(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(id);
  }, [pairingQr?.expiresAtEpochS]);

  useEffect(() => {
    Promise.all([
      apiFetch('/api/benchmarks').then((r) => (r.ok ? r.json() : [])).catch(() => []),
      apiFetch('/api/history').then((r) => (r.ok ? r.json() : {})).catch(() => ({})),
      apiFetch('/api/cluster/network-audit')
        .then((r) => (r.ok ? (r.json() as Promise<ClusterNetworkAuditReport>) : null))
        .catch(() => null),
    ]).then(([benchmarks, history, audit]) => {
      const benchmarkCount = Array.isArray(benchmarks)
        ? benchmarks.length
        : Array.isArray((benchmarks as { runs?: unknown[] })?.runs)
          ? (benchmarks as { runs: unknown[] }).runs.length
          : 0;
      const profileCount = Object.keys(
        (history as { profiles?: Record<string, unknown> }).profiles ?? {}
      ).length;
      setDiagnostics({ benchmarks: benchmarkCount, history: profileCount });
      if (audit) setNetworkAudit(audit);
    });
  }, [plan?.totalSafePoolMb, plan?.nodes.length]);

  const origin =
    typeof window !== 'undefined'
      ? window.location.origin
      : `http://${liveHardware?.hostIp || '127.0.0.1'}:3000`;
  const v1Base = `${origin}/v1`;
  const apiToken = getApiToken();
  const maskedApiKey = apiToken ? '<CLUSTER_API_TOKEN>' : 'silica-local';
  const apiKey = apiToken || 'silica-local';
  const authHeader = apiToken ? `-H "Authorization: Bearer ${apiToken}" \\\n  ` : '';
  const maskToken = (text: string) =>
    apiToken && !showApiToken ? text.split(apiToken).join(maskedApiKey) : text;

  const copyText = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId(null), 1600);
    } catch {
      // ignore
    }
  };

  const runLiveV1Check = async () => {
    setProbing(true);
    setProbeResult(null);
    try {
      const t0 = performance.now();
      const res = await apiFetch('/v1/models');
      const data = await res.json();
      const elapsedMs = (performance.now() - t0).toFixed(1);
      setProbeResult(`// GET /v1/models (${elapsedMs} ms round-trip)\n${JSON.stringify(data, null, 2)}`);
    } catch {
      setProbeResult('Error probing /v1/models');
    } finally {
      setProbing(false);
    }
  };

  const runNetworkAuditCheck = async () => {
    setLoadingAudit(true);
    try {
      const res = await apiFetch('/api/cluster/network-audit');
      if (res.ok) {
        const report = (await res.json()) as ClusterNetworkAuditReport;
        setNetworkAudit(report);
      }
    } finally {
      setLoadingAudit(false);
    }
  };

  const sizerMetrics = useMemo(() => {
    const kvMb = estimateKvCacheMb(
      activeModel.layers,
      selectedCtxTier,
      selectedKvQuant,
      activeModel.totalParamsB,
      activeModel.headCountKv
    );
    const totalNeedMb = Math.round(activeModel.sizeMb * 1.06 + kvMb);
    const clusterPoolMb = plan?.totalSafePoolMb ?? 16384;
    const masterOnlyPoolMb = plan?.masterOnlySafePoolMb ?? clusterPoolMb;
    const fitsCluster = clusterPoolMb >= totalNeedMb;
    const fitsMasterSolo = masterOnlyPoolMb >= totalNeedMb;
    const ubatch = plan?.wifi24GhzRescueActive ? 64 : (plan?.recommendedUbatchSize ?? 256);
    return {
      kvMb,
      totalNeedMb,
      clusterPoolMb,
      masterOnlyPoolMb,
      fitsCluster,
      fitsMasterSolo,
      ubatch,
    };
  }, [activeModel, selectedCtxTier, selectedKvQuant, plan]);

  const handleApplyCodingProfile = async () => {
    if (!onAutoTune) return;
    setApplyingProfile(true);
    setProfileMsg(null);
    try {
      const res = await onAutoTune({
        contextLength: selectedCtxTier,
        kvCacheQuant: selectedKvQuant,
        enableJinja: true,
        contBatching: true,
        cacheReuse: 256,
        ubatchSize: sizerMetrics.ubatch,
      });
      setProfileMsg({ ok: res.ok, text: res.message });
    } finally {
      setApplyingProfile(false);
    }
  };

  const ideProfiles = [
    {
      id: 'continue-dev',
      title: 'Continue.dev (~/.continue/config.json)',
      badge: 'VS Code / JetBrains',
      code: `{
  "models": [
    {
      "title": "Silica Cluster (${activeModel.name})",
      "provider": "openai",
      "model": "${activeModel.id}",
      "apiBase": "${v1Base}",
      "apiKey": "${apiKey}",
      "contextLength": ${selectedCtxTier},
      "completionOptions": {
        "temperature": 0.2,
        "maxTokens": 4096
      }
    }
  ],
  "tabAutocompleteModel": {
    "title": "Silica FIM Autocomplete",
    "provider": "openai",
    "model": "${activeModel.id}",
    "apiBase": "${v1Base}",
    "apiKey": "${apiKey}"
  }
}`,
    },
    {
      id: 'cline-roo',
      title: 'Cline / Roo Code (Autonomous Coding Agent)',
      badge: 'Tool Calling + --jinja',
      code: `API Provider: OpenAI Compatible
Base URL:     ${v1Base}
API Key:      ${apiKey}
Model ID:     ${activeModel.id}
Context Size: ${selectedCtxTier} tokens (KV Quant: ${selectedKvQuant.toUpperCase()})
Native Tools: Enabled (--jinja + --cache-reuse 256 prefix caching)`,
    },
    {
      id: 'aider-cli',
      title: 'Aider CLI (.aider.conf.yml & Terminal)',
      badge: 'Git Architect Mode',
      code: `# Launch Aider directly against the distributed Silica Cluster:
OPENAI_API_BASE=${v1Base} \\
OPENAI_API_KEY=${apiKey} \\
aider --model openai/${activeModel.id} --architect --edit-format diff

# Or save to .aider.conf.yml:
openai-api-base: ${v1Base}
openai-api-key: ${apiKey}
model: openai/${activeModel.id}
map-tokens: 2048`,
    },
    {
      id: 'cursor-ide',
      title: 'Cursor IDE / Windsurf Override',
      badge: 'OpenAI Base Override',
      code: `1. Open Cursor Settings -> Models
2. Add Model: "${activeModel.id}"
3. Override OpenAI Base URL: ${v1Base}
4. OpenAI API Key: ${apiKey}
5. Cluster Shards: ${plan?.nodes.filter((n) => !n.pruned && n.allocatedLayers > 0).length ?? 1} active nodes (~${(plan?.estimatedClusterTokPerSec ?? 18).toFixed(1)} tok/s)`,
    },
    {
      id: 'opencode-claude',
      title: 'OpenCode / Claude Code Local Provider',
      badge: 'Terminal Agent',
      code: `export OPENAI_BASE_URL="${v1Base}"
export OPENAI_API_KEY="${apiKey}"
export SILICA_MODEL="${activeModel.id}"
export SILICA_CONTEXT_WINDOW="${selectedCtxTier}"
opencode --provider openai --model "${activeModel.id}"`,
    },
    {
      id: 'curl-sdk',
      title: 'cURL / OpenAI SDK (Streaming + Function Calling)',
      badge: 'REST / SSE',
      code: `curl -N ${v1Base}/chat/completions \\
  ${authHeader}-H "Content-Type: application/json" \\
  -d '{
    "model": "${activeModel.id}",
    "stream": true,
    "messages": [{"role": "user", "content": "Refactor this module for zero-copy streaming"}],
    "tools": [{"type": "function", "function": {"name": "apply_diff", "parameters": {"type": "object"}}}]
  }'`,
    },
  ];

  return (
    <div className="space-y-4">
      {/* Header Banner */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
        <div>
          <div className="flex items-center gap-2">
            <Code2 className="w-4 h-4 text-emerald-500" />
            <h1 className="text-base font-bold text-[var(--text-primary)]">
              Local Coding Assistant Hub (IDEs, CLI Agents &amp; OpenAI /v1 Gateway)
            </h1>
          </div>
          <p className="text-xs text-[var(--text-muted)] mt-0.5">
            Connect Continue.dev, Cline, Aider, Cursor, and OpenCode to your sharded {activeModel.name} cluster with <code className="font-mono-num">--jinja</code> tool calling and <code className="font-mono-num">--cache-reuse 256</code> prompt prefix caching.
          </p>
        </div>
        <div className="text-xs font-mono-num text-[var(--text-secondary)] shrink-0">
          {engineStatus?.running
            ? `Live · ${engineStatus.upstreamUrl}`
            : `Plan Ready · ~${(plan?.estimatedClusterTokPerSec ?? 0).toFixed(1)} tok/s`}
        </div>
      </div>

      {/* ===================================================================== */}
      {/* 1. REPOSITORY CONTEXT & KV CACHE BUDGET SIZER                         */}
      {/* ===================================================================== */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <div className="flex items-center gap-2">
              <Sliders className="w-4 h-4 text-sky-500" />
              <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
                Repository Context Window &amp; Distributed KV Budget Sizer
              </h2>
            </div>
            <p className="text-[11px] text-[var(--text-muted)] mt-0.5">
              KV cache is charged per-layer to the node owning that transformer block. Select your repository context profile to verify zero-OOM cluster residency.
            </p>
          </div>

          {onAutoTune && (
            <button
              type="button"
              disabled={applyingProfile}
              onClick={handleApplyCodingProfile}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-semibold transition-colors"
            >
              {applyingProfile ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
              ) : (
                <Sparkles className="w-3.5 h-3.5" />
              )}
              <span>Apply Coding Profile (-c {selectedCtxTier.toLocaleString()} · {selectedKvQuant})</span>
            </button>
          )}
        </div>

        {profileMsg && (
          <div
            className={`rounded-md border p-2.5 text-xs ${
              profileMsg.ok
                ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                : 'border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-300'
            }`}
          >
            {profileMsg.text}
          </div>
        )}

        {/* Context Tier Selector Cards */}
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2.5">
          {CODING_CONTEXT_TIERS.map((tier) => {
            const active = selectedCtxTier === tier.tokens;
            const tierKvMb = estimateKvCacheMb(
              activeModel.layers,
              tier.tokens,
              tier.kvQuant,
              activeModel.totalParamsB,
              activeModel.headCountKv
            );
            return (
              <button
                key={tier.tokens}
                type="button"
                onClick={() => {
                  setSelectedCtxTier(tier.tokens);
                  setSelectedKvQuant(tier.kvQuant);
                }}
                className={`text-left p-3 rounded-md border transition-colors ${
                  active
                    ? 'border-emerald-500/50 bg-[var(--accent-soft)]'
                    : 'border-[var(--border-subtle)] bg-[var(--surface-2)]/50 hover:bg-[var(--surface-2)]'
                }`}
              >
                <div className="flex items-center justify-between font-mono-num">
                  <span className="text-xs font-bold text-[var(--text-primary)]">{tier.label}</span>
                  <span className="text-[11px] text-sky-600 dark:text-sky-400">
                    KV {tierKvMb} MB ({tier.kvQuant})
                  </span>
                </div>
                <p className="text-[11px] text-[var(--text-muted)] mt-1 leading-snug">
                  {tier.useCase}
                </p>
              </button>
            );
          })}
        </div>

        {/* Sizer Telemetry Readout Bar */}
        <div className="grid grid-cols-1 sm:grid-cols-4 gap-2.5 pt-2 border-t border-[var(--border-subtle)] font-mono-num text-xs">
          <div className="p-2.5 rounded border border-[var(--border-subtle)] bg-[var(--surface-2)]/50">
            <div className="text-[10px] uppercase text-[var(--text-muted)]">Model + KV Total Need</div>
            <div className="text-sm font-bold text-[var(--text-primary)] mt-0.5">
              {(sizerMetrics.totalNeedMb / 1024).toFixed(1)} GB ({sizerMetrics.kvMb} MB KV)
            </div>
          </div>
          <div className="p-2.5 rounded border border-[var(--border-subtle)] bg-[var(--surface-2)]/50">
            <div className="text-[10px] uppercase text-[var(--text-muted)]">Single PC vs Cluster Fit</div>
            <div className="text-sm font-bold mt-0.5">
              <span className={sizerMetrics.fitsMasterSolo ? 'text-emerald-500' : 'text-amber-500'}>
                PC {(sizerMetrics.masterOnlyPoolMb / 1024).toFixed(1)}G
              </span>
              {' → '}
              <span className={sizerMetrics.fitsCluster ? 'text-emerald-500' : 'text-rose-500'}>
                Cluster {(sizerMetrics.clusterPoolMb / 1024).toFixed(1)}G
              </span>
            </div>
          </div>
          <div className="p-2.5 rounded border border-[var(--border-subtle)] bg-[var(--surface-2)]/50">
            <div className="text-[10px] uppercase text-[var(--text-muted)]">Prompt Prefix Reuse</div>
            <div className="text-sm font-bold text-emerald-600 dark:text-emerald-400 mt-0.5">
              --cache-reuse 256 · -ub {sizerMetrics.ubatch}
            </div>
          </div>
          <div className="p-2.5 rounded border border-[var(--border-subtle)] bg-[var(--surface-2)]/50">
            <div className="text-[10px] uppercase text-[var(--text-muted)]">KV Cache Quantization</div>
            <div className="flex items-center gap-1.5 mt-1">
              {(['f16', 'q8_0', 'q4_0'] as const).map((q) => (
                <button
                  key={q}
                  type="button"
                  onClick={() => setSelectedKvQuant(q)}
                  className={`px-2 py-0.5 rounded border text-[11px] uppercase ${
                    selectedKvQuant === q
                      ? 'border-emerald-500/50 bg-[var(--accent-soft)] text-[var(--accent)] font-bold'
                      : 'border-[var(--border-subtle)] text-[var(--text-muted)]'
                  }`}
                >
                  {q}
                </button>
              ))}
            </div>
          </div>
        </div>
      </div>

      {/* ===================================================================== */}
      {/* 2. OPENAI /V1 GATEWAY BAR & LIVE TESTER                               */}
      {/* ===================================================================== */}
      <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
        <div className="space-y-0.5">
          <p className="text-[11px] uppercase tracking-wider text-[var(--text-muted)]">
            OpenAI-Compatible Endpoint (Supports Tool Calls, Streaming &amp; 10s SSE Keepalive)
          </p>
          <p className="text-sm font-mono-num font-semibold text-[var(--text-primary)]">
            {v1Base} · Model ID: <span className="text-emerald-600 dark:text-emerald-400">{activeModel.id}</span>
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={() => copyText('base', v1Base)}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
          >
            {copiedId === 'base' ? <Check className="w-3.5 h-3.5 text-emerald-500" /> : <Copy className="w-3.5 h-3.5" />}
            {copiedId === 'base' ? 'Copied' : 'Copy Base URL'}
          </button>
          <button
            type="button"
            disabled={probing}
            onClick={runLiveV1Check}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold"
          >
            <Play className="w-3.5 h-3.5" />
            {probing ? 'Probing...' : 'Test /v1/models'}
          </button>
          <button
            type="button"
            disabled={loadingAudit}
            onClick={runNetworkAuditCheck}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
          >
            <Network className="w-3.5 h-3.5 text-sky-500" />
            {loadingAudit ? 'Auditing...' : 'Audit Link Latency'}
          </button>
        </div>
      </div>

      {probeResult && (
        <pre className="p-3.5 rounded-lg border border-[var(--border-subtle)] bg-[#090D16] font-mono-num text-xs text-slate-300 overflow-x-auto max-h-60">
          {probeResult}
        </pre>
      )}

      {/* ===================================================================== */}
      {/* 3. TURNKEY IDE & CLI CODING ASSISTANT CONFIGS                         */}
      {/* ===================================================================== */}
      {apiToken && (
        <div className="flex items-center justify-between gap-2 rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-700 dark:text-amber-300">
          <span>
            {showApiToken
              ? 'Live API token is visible in snippets below. Hide before sharing your screen.'
              : 'Live API token is masked in snippets below. Copy still inserts the real token.'}
          </span>
          <button
            type="button"
            onClick={() => setShowApiToken((v) => !v)}
            className="inline-flex items-center gap-1 px-2 py-1 rounded border border-amber-500/40 bg-[var(--surface-1)] text-[var(--text-primary)] hover:bg-[var(--surface-2)] shrink-0"
          >
            {showApiToken ? <EyeOff className="w-3 h-3" /> : <Eye className="w-3 h-3" />}
            <span>{showApiToken ? 'Hide token' : 'Reveal token'}</span>
          </button>
        </div>
      )}
      <div className="grid grid-cols-1 lg:grid-cols-2 gap-3.5">
        {ideProfiles.map((s) => (
          <div
            key={s.id}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-3.5 flex flex-col gap-2.5"
          >
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0">
                <h2 className="text-xs font-semibold text-[var(--text-primary)] flex items-center gap-1.5">
                  <Terminal className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
                  <span className="truncate">{s.title}</span>
                </h2>
                <div className="text-[10px] font-mono-num text-[var(--text-muted)] mt-0.5">
                  {s.badge}
                </div>
              </div>
              <button
                type="button"
                onClick={() => copyText(s.id, s.code)}
                className="inline-flex items-center gap-1 px-2 py-1 rounded border border-[var(--border-subtle)] bg-[var(--surface-2)] text-[11px] text-[var(--text-secondary)] hover:text-[var(--text-primary)] shrink-0"
                aria-label={`Copy ${s.title}`}
              >
                {copiedId === s.id ? (
                  <>
                    <Check className="w-3 h-3 text-emerald-500" />
                    <span>Copied</span>
                  </>
                ) : (
                  <>
                    <Copy className="w-3 h-3" />
                    <span>Copy</span>
                  </>
                )}
              </button>
            </div>
            <pre className="flex-1 p-3 rounded-md border border-[var(--border-subtle)] bg-[#090D16] font-mono-num text-[11px] text-slate-300 overflow-x-auto leading-relaxed">
              {maskToken(s.code)}
            </pre>
          </div>
        ))}
      </div>

      {/* ===================================================================== */}
      {/* 4. LIVE MULTI-TRANSPORT NETWORK & PIPELINE HANDOFF AUDIT              */}
      {/* ===================================================================== */}
      {networkAudit && (
        <section className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Activity className="w-4 h-4 text-emerald-500" />
              <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
                Multi-Transport Network Link &amp; CSMA/CA Pipeline Audit
              </h2>
            </div>
            <div className="text-xs font-mono-num text-[var(--text-secondary)]">
              Grade: <strong className="text-emerald-500">{networkAudit.overallGrade}</strong> · Total Handoff: <strong>{networkAudit.totalHandoffLatencyMsPerToken} ms/tok</strong> · 2.4 GHz Airtime Factor: <strong>{networkAudit.airtimeCollisionMultiplier}×</strong> · -ub {networkAudit.recommendedUbatchSize}
            </div>
          </div>

          <div className="overflow-x-auto">
            <table className="w-full text-left text-[11px] font-mono-num border-collapse">
              <thead>
                <tr className="border-b border-[var(--border-subtle)] text-[10px] uppercase text-[var(--text-muted)]">
                  <th className="py-2 pr-3">Node</th>
                  <th className="py-2 px-3">Transport</th>
                  <th className="py-2 px-3 text-right">RTT p50 / p95</th>
                  <th className="py-2 px-3 text-right">Throughput</th>
                  <th className="py-2 px-3 text-right">Hop Handoff</th>
                  <th className="py-2 pl-3">Link Recommendation</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--border-subtle)]">
                {networkAudit.nodes.map((n) => (
                  <tr key={n.nodeId} className="hover:bg-[var(--surface-2)]/40">
                    <td className="py-2 pr-3 font-sans font-medium text-[var(--text-primary)]">
                      {n.label}
                    </td>
                    <td className="py-2 px-3 text-[var(--text-secondary)]">{n.linkType}</td>
                    <td className="py-2 px-3 text-right text-[var(--text-primary)]">
                      {n.rttP50Ms.toFixed(1)} / {n.rttP95Ms.toFixed(1)} ms
                    </td>
                    <td className="py-2 px-3 text-right text-[var(--text-secondary)]">
                      {Math.round(n.bandwidthMbps)} Mbps
                    </td>
                    <td className="py-2 px-3 text-right text-sky-600 dark:text-sky-400">
                      +{n.estimatedHandoffMs.toFixed(1)} ms
                    </td>
                    <td className="py-2 pl-3 font-sans text-[11px] text-[var(--text-muted)]">
                      {n.recommendation}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {/* Scannable Single-Use Worker Pairing QR */}
      <section className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <div className="flex items-center gap-2">
              <QrCode className="w-4 h-4 text-emerald-500" />
              <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
                Worker Pairing QR (ISO 18004 · Single-Use)
              </h2>
            </div>
            <p className="text-[11px] text-[var(--text-muted)] mt-0.5">
              Scan from the Android worker app to claim a one-time pairing session via{' '}
              <code className="font-mono-num">/api/pairing/claim</code>. Reusable bearer tokens and cluster secrets are never embedded in the QR.
            </p>
          </div>
          <button
            type="button"
            onClick={() => void fetchPairingQr()}
            disabled={loadingQr}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--surface-2)] hover:bg-[var(--surface-3)] text-xs font-medium text-[var(--text-primary)] disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${loadingQr ? 'animate-spin' : ''}`} />
            Regenerate Pairing Code
          </button>
        </div>

        {pairingQr && Array.isArray(pairingQr.matrix) && pairingQr.matrix.length >= 21 ? (
          <div className="flex flex-col sm:flex-row items-start sm:items-center gap-4">
            <div
              className="rounded-lg border border-[var(--border-subtle)] bg-white p-2 shrink-0"
              data-testid="worker-pairing-qr"
            >
              {(() => {
                const mat = pairingQr.matrix;
                const size = mat.length;
                const qz = 4;
                const full = size + qz * 2;
                const dParts: string[] = [];
                for (let r = 0; r < size; r++) {
                  for (let c = 0; c < size; c++) {
                    if (mat[r][c]) {
                      dParts.push(`M${c + qz},${r + qz}h1v1h-1z`);
                    }
                  }
                }
                return (
                  <svg
                    width={168}
                    height={168}
                    viewBox={`0 0 ${full} ${full}`}
                    shapeRendering="crispEdges"
                    role="img"
                    aria-label="Single-use worker pairing QR code"
                  >
                    <rect width={full} height={full} fill="#ffffff" />
                    <path d={dParts.join('')} fill="#0f172a" />
                  </svg>
                );
              })()}
            </div>
            <div className="space-y-1.5 text-xs min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2 font-mono-num">
                <span className="px-2 py-0.5 rounded bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/30 text-[11px] font-semibold">
                  {pairingQr.matrix.length}×{pairingQr.matrix.length} QR-M
                </span>
                {pairingQr.expiresAtEpochS && (
                  <span className="text-[11px] text-[var(--text-secondary)]">
                    {Math.max(0, pairingQr.expiresAtEpochS - nowEpochS) > 0
                      ? `Expires in ${Math.floor(Math.max(0, pairingQr.expiresAtEpochS - nowEpochS) / 60)}m ${Math.max(0, pairingQr.expiresAtEpochS - nowEpochS) % 60}s`
                      : 'Expired — regenerate code'}
                  </span>
                )}
              </div>
              <div className="text-[11px] text-[var(--text-muted)]">
                Coordinator endpoint:{' '}
                <code className="font-mono-num text-[var(--text-primary)]">{pairingQr.endpoint}</code>
              </div>
              <div className="text-[11px] text-[var(--text-muted)] break-all">
                URI:{' '}
                <code className="font-mono-num text-[var(--text-secondary)]">
                  {pairingQr.rawPayload}
                </code>
              </div>
            </div>
          </div>
        ) : qrError ? (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-rose-500/40 bg-rose-500/10 p-3 text-xs text-rose-700 dark:text-rose-300">
            <span>{qrError}</span>
            <button
              type="button"
              onClick={() => void fetchPairingQr()}
              disabled={loadingQr}
              className="px-2.5 py-1 rounded border border-rose-500/40 bg-[var(--surface-1)] text-[var(--text-primary)] hover:bg-[var(--surface-2)] disabled:opacity-50"
            >
              Retry
            </button>
          </div>
        ) : (
          <div className="text-xs text-[var(--text-muted)]">
            Generating scannable pairing QR...
          </div>
        )}
      </section>

      {/* Engine Diagnostics Footer */}
      <section className="rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] p-4 space-y-2.5">
        <div className="flex items-center gap-2">
          <Cpu className="w-4 h-4 text-[var(--text-muted)]" />
          <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-primary)]">
            Coordinator Runtime Diagnostics
          </h2>
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 text-xs font-mono-num">
          <div className="rounded-md border border-[var(--border-subtle)] p-2.5">
            <p className="text-[var(--text-muted)]">Last coordinator event</p>
            <p className="mt-1 text-[var(--text-primary)] break-words">
              {engineStatus?.lastEvent || 'Coordinator active'}
            </p>
          </div>
          <div className="rounded-md border border-[var(--border-subtle)] p-2.5">
            <p className="text-[var(--text-muted)]">Recorded benchmark runs</p>
            <p className="mt-1 text-lg font-bold text-[var(--text-primary)]">{diagnostics.benchmarks}</p>
          </div>
          <div className="rounded-md border border-[var(--border-subtle)] p-2.5">
            <p className="text-[var(--text-muted)]">Learned hardware profiles</p>
            <p className="mt-1 text-lg font-bold text-[var(--text-primary)]">{diagnostics.history}</p>
          </div>
        </div>
      </section>
    </div>
  );
};
