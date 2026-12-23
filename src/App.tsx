import { API_AUTH_CHANGED_EVENT, apiFetch, initApiTokenFromUrl } from './service/apiAuth';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  Activity,
  Boxes,
  ChevronLeft,
  ChevronRight,
  MessageSquare,
  Moon,
  Network,
  PanelLeft,
  Play,
  PlugZap,
  Settings as SettingsIcon,
  SlidersHorizontal,
  Square,
  Sun,
  Usb,
} from 'lucide-react';
import {
  BackendTuningConfig,
  ClusterSimulationConfig,
  EngineRuntimeStatus,
  GGUF_MODEL_PRESETS,
  GgufModelPreset,
  ClusterTuningAdvice,
  LiveHardwareProbe,
  ConnectedWorkerInfo,
  RuntimeClusterSnapshot,
  StarClusterPlan,
  VmLabProcessInfo,
  VmLabVerificationReport,
} from './types/starCluster';
import { createDefaultBackendTuningConfig } from './domain/backendTuner';
import {
  SilicaSettings,
  ThemeMode,
  dismissMigrationBanner,
  loadSettings,
  resolveDarkTheme,
  saveSettings,
  shouldShowMigrationBanner,
} from './domain/settings';
import { SettingsPage } from './components/SettingsPage';
import {
  ChatTurn,
  SseStreamStatus,
  clearChatStateCache,
  createDefaultSseStreamStatus,
  loadChatStateCache,
} from './domain/chatStateCache';
import { invalidatePrefixCacheForSlot } from './domain/promptPrefixCache';
import {
  ChatSessionDetail,
  ChatSessionSummary,
  createChatSession,
  deleteChatSession,
  getChatSession,
  listChatSessions,
  saveChatSession,
} from './service/chatSessions';
import { StarClusterDashboard } from './components/StarClusterDashboard';
import { ModelsHubPage } from './components/ModelsHubPage';
import { ChatStatePersister, STABLE_CHAT_PERSISTER_KEY } from './components/ChatStatePersister';
import { ClusterVisualizerTab } from './components/ClusterVisualizerTab';
import { ApiHarnessConnectPage } from './components/ApiHarnessConnectPage';
import { ModelLoadConfigDrawer } from './components/ModelLoadConfigDrawer';
import { useToast } from './components/Toaster';
import { ConnectModal } from './components/ConnectModal';

type NavTab = 'chat' | 'visualizer' | 'cluster' | 'models' | 'connect' | 'settings';
const EMPTY_PLAN: StarClusterPlan = {
  tierCode: 'C',
  tierLabel: 'Waiting for coordinator',
  masterId: '',
  fitVerdict: 'Streaming',
  fitsInMemory: false,
  fitsSafely: false,
  doesNotFitReason: null,
  overflowMb: 0,
  degradedFallback: false,
  degradedReason: null,
  modelFingerprint: '',
  engineFingerprint: '',
  topologyFingerprint: '',
  assignmentEpoch: 0,
  workerEndpoints: [],
  invariantErrors: [],
  totalSafePoolMb: 0,
  totalVramPoolMb: 0,
  neededMb: 0,
  kvCacheTotalMb: 0,
  coveragePct: 0,
  overallThermalState: 'COOL',
  estimatedClusterTokPerSec: 0,
  activeParamsPerTokenB: 0,
  totalParamsB: 0,
  nodes: [],
  tensorSplit: [],
  tensorSplitLabel: '',
  tensorSplitCsv: '',
  useNoMmap: false,
  mmapStreaming: true,
  autoNkvo: false,
  cliArgs: [],
};


initApiTokenFromUrl();

function resolveInitialNavTab(): NavTab {
  if (typeof window === 'undefined') return 'chat';
  const requested = new URLSearchParams(window.location.search).get('tab');
  if (
    requested === 'chat' ||
    requested === 'visualizer' ||
    requested === 'cluster' ||
    requested === 'models' ||
    requested === 'connect' ||
    requested === 'settings'
  ) {
    return requested;
  }
  return 'chat';
}

export function App() {
  const toast = useToast();
  const [activeTab, setActiveTab] = useState<NavTab>(resolveInitialNavTab);
  const [clusterSubTab, setClusterSubTab] = useState<'topology' | 'nodes'>('topology');
  const [railCollapsed, setRailCollapsed] = useState<boolean>(false);
  const [connectingUsb, setConnectingUsb] = useState<boolean>(false);
  const [settings, setSettings] = useState<SilicaSettings>(() => loadSettings().settings);
  const [showMigratedBanner, setShowMigratedBanner] = useState<boolean>(() => shouldShowMigrationBanner());
  const themeMode: ThemeMode = settings.themeMode;
  const isDarkTheme = resolveDarkTheme(themeMode);

  const updateSettings = useCallback((next: SilicaSettings) => {
    setSettings(next);
    saveSettings(next);
    void apiFetch('/api/settings', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ engine: next.engine, updateChannel: next.updateChannel }),
    }).catch(() => undefined);
  }, []);

  const cycleThemeMode = useCallback(() => {
    updateSettings({
      ...settings,
      themeMode: themeMode === 'system' ? (isDarkTheme ? 'light' : 'dark') : themeMode === 'light' ? 'dark' : 'system',
    });
  }, [settings, themeMode, isDarkTheme, updateSettings]);
  const [loadConfigOpen, setLoadConfigOpen] = useState<boolean>(false);

  const [activeModel, setActiveModel] = useState<GgufModelPreset>(GGUF_MODEL_PRESETS[0]);
  const [availableModels, setAvailableModels] = useState<GgufModelPreset[]>(GGUF_MODEL_PRESETS);
  const [tuningConfig, setTuningConfig] = useState<BackendTuningConfig>(() =>
    createDefaultBackendTuningConfig(GGUF_MODEL_PRESETS[0], settings.engine.defaultGpuAssist)
  );
  const [liveHardware, setLiveHardware] = useState<LiveHardwareProbe | undefined>(undefined);
  const [engineStatus, setEngineStatus] = useState<EngineRuntimeStatus>({
    running: false,
    draining: false,
    activeTurns: 0,
    upstreamUrl: null,
    serverType: 'offline',
    hasMmproj: Boolean(GGUF_MODEL_PRESETS[0].mmprojPath),
    mmprojPath: GGUF_MODEL_PRESETS[0].mmprojPath ?? null,
    lastEvent: 'Engine offline — load a GGUF model or connect a local server',
    stderrTail: '',
    reloadProgressPct: 0,
  });
  const [upstreamUrl, setUpstreamUrl] = useState<string>('');
  const [serverPlan, setServerPlan] = useState<StarClusterPlan | null>(null);
  const [tuningAdvice, setTuningAdvice] = useState<ClusterTuningAdvice | null>(null);
  const [connectedWorkers, setConnectedWorkers] = useState<ConnectedWorkerInfo[]>([]);
  const [masterHardware, setMasterHardware] = useState<RuntimeClusterSnapshot['masterHardware']>(null);
  const [simulationConfig, setSimulationConfig] = useState<ClusterSimulationConfig | undefined>(undefined);
  const [vmLabProcesses, setVmLabProcesses] = useState<VmLabProcessInfo[]>([]);
  const [lastVmVerificationReport, setLastVmVerificationReport] = useState<VmLabVerificationReport | null>(null);
  const [coordinatorReachable, setCoordinatorReachable] = useState(true);
  const [lastSuccessAt, setLastSuccessAt] = useState<number | null>(null);
  const [serverVersion, setServerVersion] = useState<{
    version: string;
    buildSha: string;
    runtime?: string;
  } | null>(null);
  const isRustProductionRuntime = serverVersion?.runtime === 'rust-clusterd';
  const [configDirty, setConfigDirty] = useState<boolean>(false);
  const configDirtyRef = useRef<boolean>(false);
  const hasHydratedConfigRef = useRef<boolean>(false);

  const markConfigDirty = useCallback((dirty: boolean) => {
    configDirtyRef.current = dirty;
    setConfigDirty(dirty);
  }, []);

  // State-caching layer persisting active chat turns & SSE stream status to localStorage
  const [chatSessions, setChatSessions] = useState<ChatSessionSummary[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [chatMessages, setChatMessages] = useState<ChatTurn[]>([]);
  const [chatStreamStatus, setChatStreamStatus] = useState<SseStreamStatus>(() =>
    createDefaultSseStreamStatus('')
  );
  const skipNextChatSaveRef = useRef(true);
  const chatSaveStateRef = useRef<{ sessionId: string | null; messages: ChatTurn[] }>({
    sessionId: null,
    messages: [],
  });
  chatSaveStateRef.current = { sessionId: activeSessionId, messages: chatMessages };

  const flushChatSave = useCallback(() => {
    const { sessionId, messages } = chatSaveStateRef.current;
    if (sessionId) {
      void saveChatSession(sessionId, { messages }).catch(() => undefined);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    const modelKey = activeModel.id || activeModel.name;

    const hydrate = async () => {
      flushChatSave();
      try {
        let sessions = await listChatSessions(modelKey);
        let target: ChatSessionDetail | null = null;
        if (sessions.length === 0) {
          const legacy = loadChatStateCache();
          if (legacy.messages.length > 0) {
            target = await createChatSession(modelKey, undefined, legacy.messages);
            clearChatStateCache();
            sessions = [target];
          }
        }
        if (cancelled) return;
        if (!target) {
          if (sessions.length === 0) {
            target = await createChatSession(modelKey);
            if (cancelled) return;
            sessions = [target];
          } else {
            target = await getChatSession(sessions[0].id);
          }
        }
        if (cancelled) return;
        skipNextChatSaveRef.current = true;
        setChatSessions(sessions);
        setActiveSessionId(target.id);
        setChatMessages(target.messages);
        setChatStreamStatus(createDefaultSseStreamStatus(activeModel.name));
      } catch {
        if (cancelled) return;
        skipNextChatSaveRef.current = true;
        setChatSessions([]);
        setActiveSessionId(null);
        setChatMessages([]);
        setChatStreamStatus(createDefaultSseStreamStatus(activeModel.name));
      }
    };

    void hydrate();
    return () => {
      cancelled = true;
    };
  }, [activeModel.id, activeModel.name, flushChatSave]);

  useEffect(() => {
    if (skipNextChatSaveRef.current) {
      skipNextChatSaveRef.current = false;
      return;
    }
    if (!activeSessionId) return;
    const timer = window.setTimeout(() => {
      void saveChatSession(activeSessionId, { messages: chatMessages })
        .then(() => {
          setChatSessions((prev) =>
            prev.map((session) =>
              session.id === activeSessionId
                ? { ...session, messageCount: chatMessages.length, updatedAt: Date.now() }
                : session
            )
          );
        })
        .catch(() => undefined);
    }, 500);
    return () => window.clearTimeout(timer);
  }, [activeSessionId, chatMessages]);

  useEffect(() => {
    const onHide = () => {
      if (document.visibilityState === 'hidden') flushChatSave();
    };
    window.addEventListener('pagehide', flushChatSave);
    document.addEventListener('visibilitychange', onHide);
    return () => {
      window.removeEventListener('pagehide', flushChatSave);
      document.removeEventListener('visibilitychange', onHide);
    };
  }, [flushChatSave]);

  const handleSelectChatSession = useCallback(
    async (id: string) => {
      if (id === activeSessionId) return;
      flushChatSave();
      try {
        const session = await getChatSession(id);
        skipNextChatSaveRef.current = true;
        setActiveSessionId(session.id);
        setChatMessages(session.messages);
        setChatStreamStatus(createDefaultSseStreamStatus(activeModel.name));
      } catch {
        // Keep the current session if the server cannot load the requested one.
      }
    },
    [activeModel.name, activeSessionId, flushChatSave]
  );

  const handleNewChatSession = useCallback(async () => {
    flushChatSave();
    const modelKey = activeModel.id || activeModel.name;
    try {
      const session = await createChatSession(modelKey);
      skipNextChatSaveRef.current = true;
      setChatSessions((prev) => [session, ...prev]);
      setActiveSessionId(session.id);
      setChatMessages([]);
      setChatStreamStatus(createDefaultSseStreamStatus(activeModel.name));
    } catch {
      // Session creation failures are surfaced by the next coordinator poll.
    }
  }, [activeModel.id, activeModel.name, flushChatSave]);

  const handleRenameChatSession = useCallback(
    async (id: string, title: string) => {
      if (!title.trim()) return;
      try {
        const updated = await saveChatSession(id, { title: title.trim() });
        setChatSessions((prev) => prev.map((s) => (s.id === id ? updated : s)));
      } catch {
        // Ignore rename failures.
      }
    },
    []
  );

  const handleDeleteChatSession = useCallback(
    async (id: string) => {
      flushChatSave();
      try {
        invalidatePrefixCacheForSlot(id);
        await deleteChatSession(id);
        const remaining = chatSessions.filter((session) => session.id !== id);
        setChatSessions(remaining);
        if (id === activeSessionId) {
          if (remaining.length > 0) {
            await handleSelectChatSession(remaining[0].id);
          } else {
            const modelKey = activeModel.id || activeModel.name;
            const session = await createChatSession(modelKey);
            skipNextChatSaveRef.current = true;
            setChatSessions([session]);
            setActiveSessionId(session.id);
            setChatMessages([]);
            setChatStreamStatus(createDefaultSseStreamStatus(activeModel.name));
          }
        }
      } catch {
        // Ignore delete failures.
      }
    },
    [activeModel.id, activeModel.name, activeSessionId, chatSessions, flushChatSave, handleSelectChatSession]
  );

  const handleClearChatCache = useCallback(async () => {
    setChatMessages([]);
    setChatStreamStatus(createDefaultSseStreamStatus(activeModel.name));
    if (activeSessionId) {
      try {
        await saveChatSession(activeSessionId, { messages: [] });
        setChatSessions((prev) =>
          prev.map((session) =>
            session.id === activeSessionId ? { ...session, messageCount: 0, updatedAt: Date.now() } : session
          )
        );
      } catch {
        // Ignore clear failures.
      }
    }
  }, [activeModel.name, activeSessionId]);

  const handleOpenLoadConfig = useCallback(() => {
    setLoadConfigOpen(true);
  }, []);

  const handleCloseLoadConfig = useCallback(() => {
    setLoadConfigOpen(false);
  }, []);

  useEffect(() => {
    const root = document.documentElement;
    const media = window.matchMedia?.('(prefers-color-scheme: dark)');
    const apply = () => root.classList.toggle('dark', resolveDarkTheme(themeMode));
    apply();
    media?.addEventListener?.('change', apply);
    return () => media?.removeEventListener?.('change', apply);
  }, [themeMode]);

  useEffect(() => {
    apiFetch('/api/version')
      .then((res) => (res.ok ? res.json() : Promise.reject(new Error('version unavailable'))))
      .then((data: { version: string; buildSha: string; runtime?: string }) =>
        setServerVersion(data)
      )
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    params.set('tab', activeTab);
    window.history.replaceState({}, '', `${window.location.pathname}?${params.toString()}`);
  }, [activeTab]);

  const applyServerSnapshot = useCallback(
    (snap: RuntimeClusterSnapshot, source: 'initial' | 'poll' | 'action' = 'poll') => {
      if (snap.activeModel) setActiveModel(snap.activeModel);
      // Server state is authoritative for explicit actions and the first hydrate, but
      // background polling must never discard an unsaved local tuning draft.
      if (snap.tuningConfig && (source !== 'poll' || !configDirtyRef.current)) {
        setTuningConfig(snap.tuningConfig);
        if (source !== 'poll') markConfigDirty(false);
      }
      if (snap.engineStatus) setEngineStatus(snap.engineStatus);
      if (typeof snap.upstreamBaseUrl === 'string') setUpstreamUrl(snap.upstreamBaseUrl);
      if (snap.plan) setServerPlan(snap.plan as StarClusterPlan);
      if (snap.tuningAdvice) setTuningAdvice(snap.tuningAdvice);
      if (snap.simulationConfig) setSimulationConfig(snap.simulationConfig);
      if (snap.vmLabProcesses) setVmLabProcesses(snap.vmLabProcesses);
      if (snap.lastVmVerificationReport !== undefined) {
        setLastVmVerificationReport(snap.lastVmVerificationReport ?? null);
      }
      setConnectedWorkers(snap.connectedWorkers ?? []);
      setMasterHardware(snap.masterHardware ?? null);
    },
    [markConfigDirty]
  );

  const handleUpdateSimulation = useCallback(
    async (patch: Partial<ClusterSimulationConfig>) => {
      try {
        const res = await apiFetch('/api/cluster/simulate', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(patch),
        });
        if (res.ok) {
          const data = (await res.json()) as {
            simulationConfig?: ClusterSimulationConfig;
            snapshot?: RuntimeClusterSnapshot;
          };
          if (data.simulationConfig) setSimulationConfig(data.simulationConfig);
          if (data.snapshot) applyServerSnapshot(data.snapshot, 'action');
        }
      } catch {
        toast('error', 'Failed to update cluster fleet topology');
      }
    },
    [applyServerSnapshot, toast]
  );

  const handleVerifyVmLab = useCallback(async (): Promise<VmLabVerificationReport | null> => {
    try {
      const res = await apiFetch('/api/cluster/vm-lab/verify', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({}),
      });
      const data = (await res.json().catch(() => ({}))) as {
        ok?: boolean;
        report?: VmLabVerificationReport;
        snapshot?: RuntimeClusterSnapshot;
      };
      if (data.snapshot) applyServerSnapshot(data.snapshot, 'action');
      if (data.report) {
        setLastVmVerificationReport(data.report);
        const totalMs = data.report.stages.reduce((acc, s) => acc + (s.durationMs || 0), 0);
        toast(
          data.report.overallPassed ? 'success' : 'error',
          `Live Multi-VM Verification: ${data.report.passedStages}/${data.report.totalStages} stages passed (${totalMs} ms)`
        );
        return data.report;
      }
      toast('error', 'Live VM verification endpoint returned no report');
      return null;
    } catch {
      toast('error', 'Failed to execute live Multi-VM verification');
      return null;
    }
  }, [applyServerSnapshot, toast]);

  const refreshHardware = useCallback(async () => {
    try {
      const res = await apiFetch('/api/cluster/hardware');
      if (res.ok) {
        const hw = (await res.json()) as LiveHardwareProbe;
        setLiveHardware(hw);
      }
    } catch {
      // ignore transient network errors
    }
  }, []);

  const stateEtag = useRef<string>('');
  const refreshInFlightRef = useRef(false);
  const refreshAbortRef = useRef<AbortController | null>(null);
  const pollFailureCountRef = useRef(0);
  const modelsHydratedRef = useRef(false);

  const refreshState = useCallback(
    async (options?: { force?: boolean; includeModels?: boolean }) => {
      const force = Boolean(options?.force);
      if (refreshInFlightRef.current) {
        if (!force) return;
        refreshAbortRef.current?.abort();
      }

      const controller = new AbortController();
      refreshAbortRef.current = controller;
      refreshInFlightRef.current = true;

      try {
        const stateHeaders: Record<string, string> = {};
        if (stateEtag.current) stateHeaders['If-None-Match'] = stateEtag.current;
        const shouldFetchModels = Boolean(options?.includeModels) || !modelsHydratedRef.current;

        const [stateRes, hwRes, modelsRes] = await Promise.all([
          apiFetch('/api/cluster/state', { headers: stateHeaders, signal: controller.signal }),
          apiFetch('/api/cluster/hardware', { signal: controller.signal }),
          shouldFetchModels
            ? apiFetch('/api/models', { signal: controller.signal }).catch(() => null)
            : Promise.resolve(null),
        ]);

        if (controller.signal.aborted) return;

        const nextEtag = stateRes.headers.get('etag');
        if (nextEtag) stateEtag.current = nextEtag;
        if (stateRes.status === 304) {
          // Not Modified: coordinator is reachable and the snapshot is unchanged.
          pollFailureCountRef.current = 0;
          setCoordinatorReachable(true);
          setLastSuccessAt(Date.now());
        } else if (stateRes.ok) {
          const snap = (await stateRes.json()) as RuntimeClusterSnapshot;
          if (controller.signal.aborted) return;
          applyServerSnapshot(snap, hasHydratedConfigRef.current ? 'poll' : 'initial');
          hasHydratedConfigRef.current = true;
          pollFailureCountRef.current = 0;
          setCoordinatorReachable(true);
          setLastSuccessAt(Date.now());
        } else {
          pollFailureCountRef.current = Math.min(4, pollFailureCountRef.current + 1);
          setCoordinatorReachable(false);
        }
        if (hwRes.ok) {
          const hw = (await hwRes.json()) as LiveHardwareProbe;
          if (!controller.signal.aborted) {
            setLiveHardware(hw);
          }
        }
        if (modelsRes && modelsRes.ok) {
          const mData = (await modelsRes.json()) as { models?: GgufModelPreset[] };
          if (!controller.signal.aborted) {
            modelsHydratedRef.current = true;
            if (mData.models && mData.models.length > 0) {
              setAvailableModels((prev) => {
                const seen = new Set(prev.map((model) => model.id));
                return [...prev, ...mData.models!.filter((model) => !seen.has(model.id))];
              });
            }
          }
        }
      } catch (err) {
        if ((err as { name?: string })?.name === 'AbortError' || controller.signal.aborted) {
          return;
        }
        pollFailureCountRef.current = Math.min(4, pollFailureCountRef.current + 1);
        setCoordinatorReachable(false);
      } finally {
        if (refreshAbortRef.current === controller) {
          refreshInFlightRef.current = false;
          refreshAbortRef.current = null;
        }
      }
    },
    [applyServerSnapshot]
  );

  useEffect(() => {
    let disposed = false;
    let timerId: number | null = null;
    let generation = 0;

    const clearTimer = () => {
      if (timerId !== null) {
        window.clearTimeout(timerId);
        timerId = null;
      }
    };

    const scheduleNext = () => {
      if (disposed) return;
      clearTimer();
      const backoffMultiplier = Math.min(4, Math.pow(2, pollFailureCountRef.current));
      const delayMs = 15000 * backoffMultiplier;
      timerId = window.setTimeout(async () => {
        timerId = null;
        if (disposed) return;
        if (document.visibilityState === 'visible') {
          await refreshState();
        }
        if (!disposed) scheduleNext();
      }, delayMs);
    };

    const runRefresh = (options?: { force?: boolean; includeModels?: boolean }) => {
      const myGeneration = ++generation;
      void refreshState(options).finally(() => {
        if (disposed || myGeneration !== generation) return;
        scheduleNext();
      });
    };

    runRefresh({ force: true, includeModels: true });

    const onFocusOrVisible = () => {
      if (document.visibilityState === 'visible') {
        clearTimer();
        runRefresh();
      }
    };
    window.addEventListener('focus', onFocusOrVisible);
    document.addEventListener('visibilitychange', onFocusOrVisible);
    return () => {
      disposed = true;
      generation++;
      clearTimer();
      refreshAbortRef.current?.abort();
      window.removeEventListener('focus', onFocusOrVisible);
      document.removeEventListener('visibilitychange', onFocusOrVisible);
    };
  }, [refreshState]);

  useEffect(() => {
    const onAuthChanged = () => {
      void refreshState({ force: true, includeModels: true });
    };
    window.addEventListener(API_AUTH_CHANGED_EVENT, onAuthChanged);
    return () => window.removeEventListener(API_AUTH_CHANGED_EVENT, onAuthChanged);
  }, [refreshState]);

  const plan = serverPlan ?? EMPTY_PLAN;

  const handleApplyAndReload = useCallback(
    async (
      spawnLocalBinary: boolean,
      override?: { model?: GgufModelPreset; config?: BackendTuningConfig }
    ): Promise<{ ok: boolean; message: string }> => {
      const modelToApply = override?.model ?? activeModel;
      const configToApply = override?.config ?? tuningConfig;
      try {
        const res = await apiFetch('/api/engine/reload', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            model: modelToApply,
            tuningConfig: configToApply,
            spawnLocalBinary,
          }),
        });
        const data = (await res.json().catch(() => ({}))) as {
          ok?: boolean;
          status?: string;
          error?: string;
          message?: string;
          jobId?: string;
          degradedFallback?: boolean;
          degradedReason?: string | null;
          compatibility?: {
            compatible?: boolean;
            blockers?: Array<{ title?: string; detail?: string }>;
          };
          snapshot?: RuntimeClusterSnapshot;
        };
        if (!res.ok || data.ok === false) {
          if (data.snapshot) applyServerSnapshot(data.snapshot, 'action');
          const firstBlocker = data.compatibility?.blockers?.[0];
          const message =
            data.error ||
            (firstBlocker?.title
              ? `${firstBlocker.title}: ${firstBlocker.detail ?? ''}`
              : 'Model reload failed.');
          toast('error', message);
          return { ok: false, message };
        }

        if (data.jobId && data.status === 'running') {
          let job: {
            status: string;
            pct: number;
            message: string;
            degradedFallback?: boolean;
            degradedReason?: string | null;
          } | null = null;
          let abortError: string | null = null;
          for (let attempt = 0; attempt < 600; attempt += 1) {
            await new Promise((resolve) => window.setTimeout(resolve, 250));
            const jobRes = await apiFetch(`/api/engine/jobs/${encodeURIComponent(data.jobId)}`);
            if (jobRes.status === 401 || jobRes.status === 403 || jobRes.status === 404) {
              abortError = `Reload job polling aborted (HTTP ${jobRes.status}).`;
              break;
            }
            if (!jobRes.ok) continue;
            const jobData = (await jobRes.json()) as {
              degradedFallback?: boolean;
              degradedReason?: string | null;
              job?: {
                status: string;
                pct: number;
                message: string;
                degradedFallback?: boolean;
                degradedReason?: string | null;
              };
            };
            if (jobData.job) {
              job = {
                ...jobData.job,
                degradedFallback: jobData.job.degradedFallback ?? jobData.degradedFallback,
                degradedReason: jobData.job.degradedReason ?? jobData.degradedReason,
              };
            } else {
              job = null;
            }
            if (job) {
              setEngineStatus((prev) => ({
                ...prev,
                reloadProgressPct: job?.pct ?? 0,
                lastEvent: job?.message ?? prev.lastEvent,
              }));
              if (job.status !== 'running') break;
            }
          }
          if (abortError || !job || job.status !== 'ok') {
            const message = abortError || job?.message || 'Model reload did not complete.';
            toast('error', message);
            return { ok: false, message };
          }
          let snapDegraded = Boolean(job.degradedFallback || data.degradedFallback);
          let snapDegradedReason: string | null | undefined =
            job.degradedReason ?? data.degradedReason;
          const stateRes = await apiFetch('/api/cluster/state');
          if (stateRes.ok) {
            const snap = (await stateRes.json()) as RuntimeClusterSnapshot;
            applyServerSnapshot(snap, 'action');
            if (snap.plan?.degradedFallback || snap.engineStatus?.rpcFallbackActive) {
              snapDegraded = true;
              snapDegradedReason =
                snapDegradedReason ||
                snap.plan?.degradedReason ||
                snap.engineStatus?.rpcFallbackReason;
            }
          }
          markConfigDirty(false);
          setEngineStatus((prev) => ({ ...prev, reloadProgressPct: 100 }));
          const finalMessage = snapDegraded
            ? `Degraded Fallback active: ${snapDegradedReason || job.message || 'Running on Master only after worker rollback.'}`
            : job.message;
          toast(snapDegraded ? 'error' : 'success', finalMessage);
          return { ok: true, message: finalMessage };
        }

        if (data.snapshot) applyServerSnapshot(data.snapshot, 'action');
        markConfigDirty(false);
        const message = data.degradedFallback
          ? `Degraded Fallback active: ${data.degradedReason || data.message || 'Running on Master only after worker rollback.'}`
          : data.message || 'Model configuration applied and validated.';
        toast(data.degradedFallback ? 'error' : 'success', message);
        return { ok: true, message };
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Unable to reach coordinator.';
        toast('error', message);
        return { ok: false, message };
      }
    },
    [activeModel, tuningConfig, applyServerSnapshot, markConfigDirty, toast]
  );

  const handleStopEngine = useCallback(async (): Promise<{ ok: boolean; message: string }> => {
    try {
      const res = await apiFetch('/api/engine/stop', { method: 'POST' });
      const data = (await res.json().catch(() => ({}))) as {
        ok?: boolean;
        error?: string;
        message?: string;
        snapshot?: RuntimeClusterSnapshot;
      };
      if (data.snapshot) {
        applyServerSnapshot(data.snapshot, 'action');
      }
      if (!res.ok || data.ok === false) {
        const message =
          data.error || data.message || `Failed to stop engine (HTTP ${res.status}).`;
        toast('error', message);
        return { ok: false, message };
      }
      const message = data.message || 'Engine stopped cleanly.';
      toast('success', message);
      return { ok: true, message };
    } catch (err) {
      const message =
        err instanceof Error ? err.message : 'Unable to reach coordinator to stop engine.';
      toast('error', message);
      return { ok: false, message };
    }
  }, [applyServerSnapshot, toast]);

  const handleSelectModel = useCallback(
    async (model: GgufModelPreset): Promise<{ ok: boolean; message: string }> => {
      if (model.inspectOnly) {
        const message = 'Inspected file is metadata-only. Enter its full server-side path to load it.';
        toast('error', message);
        return { ok: false, message };
      }
      if (isRustProductionRuntime && !model.isLocal && !model.localPath) {
        const message =
          'This preset has no local GGUF file; clusterd requires a server-side model file. Pick or enter a local GGUF path.';
        toast('error', message);
        return { ok: false, message };
      }
      const nextCfg: BackendTuningConfig = {
        ...createDefaultBackendTuningConfig(model, settings.engine.defaultGpuAssist),
        mmprojPath: model.mmprojPath ?? '',
      };
      try {
        const res = await apiFetch('/api/models/activate', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ model, reloadIfRunning: false }),
        });
        const data = (await res.json().catch(() => ({}))) as {
          snapshot?: RuntimeClusterSnapshot;
          error?: string;
          message?: string;
        };
        if (!res.ok) {
          markConfigDirty(true);
          const message = data.error || `Activation failed (HTTP ${res.status}).`;
          toast('error', message);
          return { ok: false, message };
        }
        // Always (re)start the engine after selecting a model. Previously this
        // only reloaded when an engine was already running, so a cold "load
        // model" left the coordinator with no upstream and chat returned 503.
        const reloaded = await handleApplyAndReload(true, { model, config: nextCfg });
        if (!reloaded.ok) {
          markConfigDirty(true);
          return reloaded;
        }
        if (data.snapshot) applyServerSnapshot(data.snapshot, 'action');
        setActiveModel(model);
        setTuningConfig(nextCfg);
        markConfigDirty(false);
        return { ok: true, message: data.message || `Activated ${model.name}.` };
      } catch (err) {
        markConfigDirty(true);
        const message = err instanceof Error ? err.message : 'Unable to reach coordinator.';
        toast('error', message);
        return { ok: false, message };
      }
    },
    [applyServerSnapshot, engineStatus?.running, handleApplyAndReload, isRustProductionRuntime, markConfigDirty, toast]
  );

  const handleUpdateConfig = useCallback(
    (patch: Partial<BackendTuningConfig>) => {
      setTuningConfig((prev) => ({ ...prev, ...patch }));
      markConfigDirty(true);
    },
    [markConfigDirty]
  );

  const handleAutoTune = useCallback(
    async (patch: Partial<BackendTuningConfig>): Promise<{ ok: boolean; message: string }> => {
      try {
        const res = await apiFetch('/api/cluster/tuning/auto-apply', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ ...patch, reloadIfRunning: engineStatus?.running }),
        });
        const data = (await res.json().catch(() => ({}))) as {
          ok?: boolean;
          error?: string;
          snapshot?: RuntimeClusterSnapshot;
          reloaded?: boolean;
        };
        if (!res.ok || data.ok === false) {
          return {
            ok: false,
            message: data.error || 'Auto-Tune could not be applied by the coordinator.',
          };
        }
        if (data.snapshot) applyServerSnapshot(data.snapshot, 'action');
        return {
          ok: true,
          message: data.reloaded
            ? 'Auto-Tune applied and engine reloaded with optimized flags.'
            : 'Auto-Tune applied to Master & worker budgets.',
        };
      } catch (err) {
        return {
          ok: false,
          message: err instanceof Error ? err.message : 'Unable to reach coordinator for Auto-Tune.',
        };
      }
    },
    [engineStatus?.running, applyServerSnapshot]
  );

  const handleResetDefaults = useCallback(() => {
    setTuningConfig({
      ...createDefaultBackendTuningConfig(activeModel, settings.engine.defaultGpuAssist),
      mmprojPath: activeModel.mmprojPath ?? '',
    });
    markConfigDirty(true);
  }, [activeModel, markConfigDirty, settings.engine.defaultGpuAssist]);

  const handleUpstreamConnected = useCallback(
    async (url: string) => {
      setUpstreamUrl(url);
      await refreshState();
    },
    [refreshState]
  );

  const navItems: Array<{ id: 'chat' | 'cluster' | 'models' | 'connect' | 'settings'; label: string; icon: React.ReactNode }> = [
    { id: 'chat', label: 'Chat', icon: <MessageSquare className="w-4 h-4 shrink-0" /> },
    { id: 'cluster', label: 'Cluster', icon: <Network className="w-4 h-4 shrink-0" /> },
    { id: 'models', label: 'Models', icon: <Boxes className="w-4 h-4 shrink-0" /> },
    { id: 'connect', label: 'Connect', icon: <PlugZap className="w-4 h-4 shrink-0" /> },
    { id: 'settings', label: 'Settings', icon: <SettingsIcon className="w-4 h-4 shrink-0" /> },
  ];

  const handleConnectUsb = useCallback(async () => {
    setConnectingUsb(true);
    try {
      const res = await apiFetch('/api/cluster/connect', { method: 'POST' });
      const data = (await res.json().catch(() => ({}))) as { connectedDevices?: number; error?: string };
      if (res.ok) {
        toast('success', `USB scan complete (${data.connectedDevices ?? 0} device(s))`);
        await refreshHardware();
        await refreshState();
      } else {
        toast('error', data.error || 'USB connect failed');
      }
    } catch {
      toast('error', 'Unable to reach coordinator for USB connect');
    } finally {
      setConnectingUsb(false);
    }
  }, [refreshHardware, refreshState, toast]);

  const activeRpcEndpoints = engineStatus?.activeRpcEndpoints || [];
  const plannedWorkerCount = plan.nodes.filter(
    (node) => node.role === 'Worker' && node.isConnected && (node.allocatedLayers ?? 0) > 0
  ).length;
  const shardedWorkerCount = engineStatus?.running
    ? connectedWorkers.filter((w) => {
        const ep = `${w.ip}:${w.ggmlRpcPort || w.rpcPort}`;
        return activeRpcEndpoints.includes(ep);
      }).length
    : plannedWorkerCount;
  const totalConnectedWorkers = connectedWorkers.length;
  const verifyingWorkerCount = connectedWorkers.filter(
    (w) => w.loadState?.phase === 'verifying'
  ).length;
  const isClusterView = activeTab === 'cluster' || activeTab === 'visualizer';

  const selectPrimaryNav = (id: 'chat' | 'cluster' | 'models' | 'connect' | 'settings') => {
    setActiveTab(id);
  };

  return (
    <div className="h-dvh bg-[var(--surface-0)] text-[var(--text-primary)] transition-colors flex flex-col md:flex-row overflow-hidden">
      {/* Focused Left Navigation Rail (Desktop md+) */}
      <aside
        aria-label="Primary navigation"
        className={`hidden md:flex flex-col shrink-0 border-r border-[var(--border-subtle)] bg-[var(--surface-1)] transition-all duration-200 ${
          railCollapsed ? 'w-16' : 'w-56'
        }`}
      >
        <div className="h-14 px-3.5 flex items-center justify-between border-b border-[var(--border-subtle)]">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="w-8 h-8 rounded-lg bg-gradient-to-br from-emerald-500 to-teal-600 flex items-center justify-center text-white font-bold text-xs shadow-sm shrink-0">
              SC
            </div>
            {!railCollapsed && (
              <div className="min-w-0 leading-tight">
                <div className="text-sm font-semibold tracking-tight truncate">Silica Cluster</div>
                <div className="text-[10px] text-[var(--text-muted)] font-mono-num truncate">
                  {serverVersion?.version ?? 'v1.0'} · {serverVersion?.buildSha ?? 'local'}
                </div>
              </div>
            )}
          </div>
          <button
            type="button"
            onClick={() => setRailCollapsed((c) => !c)}
            aria-label={railCollapsed ? 'Expand sidebar' : 'Collapse sidebar'}
            title={railCollapsed ? 'Expand sidebar' : 'Collapse sidebar'}
            className="p-1.5 rounded-lg text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--surface-2)] transition-colors"
          >
            {railCollapsed ? <ChevronRight className="w-4 h-4" /> : <ChevronLeft className="w-4 h-4" />}
          </button>
        </div>

        <nav className="flex-1 p-2.5 space-y-1 overflow-y-auto">
          {navItems.map((item) => {
            const active = item.id === 'cluster' ? isClusterView : activeTab === item.id;
            const isChatStreamingInBg =
              item.id === 'chat' &&
              !active &&
              (chatStreamStatus.phase === 'streaming' || chatStreamStatus.phase === 'connecting');
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => selectPrimaryNav(item.id)}
                aria-current={active ? 'page' : undefined}
                title={railCollapsed ? item.label : undefined}
                className={`relative w-full flex items-center gap-2.5 px-3 py-2 rounded-lg text-xs font-medium transition-all ${
                  active
                    ? 'bg-[var(--accent-soft)] text-[var(--accent)] border border-emerald-500/25 shadow-xs'
                    : 'text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--surface-2)] border border-transparent'
                } ${railCollapsed ? 'justify-center px-0' : ''}`}
              >
                {item.icon}
                {!railCollapsed && <span className="truncate">{item.label}</span>}
                {item.id === 'cluster' && !railCollapsed && totalConnectedWorkers > 0 && (
                  <span className="ml-auto px-1.5 py-0.5 rounded-full text-[10px] font-mono-num bg-[var(--surface-2)] text-[var(--text-secondary)]">
                    {totalConnectedWorkers}
                  </span>
                )}
                {isChatStreamingInBg && (
                  <span
                    aria-label="Active stream running"
                    className={`${railCollapsed ? 'absolute top-2 right-2' : 'ml-auto'} w-1.5 h-1.5 rounded-full bg-emerald-400 animate-pulse`}
                  />
                )}
              </button>
            );
          })}
        </nav>

        <div className="p-2.5 border-t border-[var(--border-subtle)] space-y-1.5">
          {!railCollapsed && (
            <div className="px-2.5 py-2 rounded-lg bg-[var(--surface-2)] text-[11px] space-y-1">
              <div className="flex items-center justify-between text-[var(--text-muted)]">
                <span>Coordinator</span>
                <span className={`font-mono-num font-medium ${coordinatorReachable ? 'text-emerald-600 dark:text-emerald-400' : 'text-amber-500'}`}>
                  {coordinatorReachable ? 'Live' : 'Offline'}
                </span>
              </div>
              <div className="flex items-center justify-between text-[var(--text-muted)]">
                <span>Workers</span>
                <span className="font-mono-num text-[var(--text-primary)]">
                  {totalConnectedWorkers} ({shardedWorkerCount} active
                  {verifyingWorkerCount > 0 ? (
                    <span className="text-amber-500 dark:text-amber-400">
                      {' '}
                      · {verifyingWorkerCount} verifying
                    </span>
                  ) : null}
                  )
                </span>
              </div>
            </div>
          )}
        </div>
      </aside>

      {/* Main Column: Top Status Strip + Workspace Canvas */}
      <div className="flex-1 min-w-0 flex flex-col overflow-hidden">
        <header className="shrink-0 h-14 border-b border-[var(--border-subtle)] bg-[var(--surface-1)]/90 backdrop-blur-md px-4 sm:px-6 flex items-center justify-between gap-3">
          {/* Left: Mobile Brand + Active Model Pill */}
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="md:hidden w-7 h-7 rounded-lg bg-gradient-to-br from-emerald-500 to-teal-600 flex items-center justify-center text-white font-bold text-[11px] shrink-0">
              SC
            </div>
            <button
              type="button"
              onClick={handleOpenLoadConfig}
              title="Configure & reload active model"
              className="inline-flex items-center gap-2 px-2.5 py-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-2)]/70 hover:border-emerald-500/40 text-xs transition-colors min-w-0"
            >
              <span
                className={`w-2 h-2 rounded-full shrink-0 ${
                  engineStatus.running ? 'bg-emerald-500' : 'bg-slate-400 dark:bg-slate-500'
                }`}
              />
              <span className="font-medium truncate max-w-[160px] sm:max-w-[260px]">
                {activeModel.name}
              </span>
              <span className="hidden sm:inline font-mono-num text-[10px] px-1.5 py-0.5 rounded bg-[var(--surface-1)] text-[var(--text-muted)]">
                {activeModel.quant}
              </span>
              <SlidersHorizontal className="w-3.5 h-3.5 text-[var(--text-muted)] shrink-0" />
            </button>
          </div>

          {/* Right: Precision Worker Pill + Quick Actions + Theme */}
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={() => selectPrimaryNav('cluster')}
              className="hidden sm:inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] hover:bg-[var(--surface-2)] text-xs font-mono-num transition-colors"
              title="View cluster topology & worker memory"
            >
              <Activity className={`w-3.5 h-3.5 ${verifyingWorkerCount > 0 ? 'text-amber-500' : totalConnectedWorkers > 0 ? 'text-emerald-500' : 'text-[var(--text-muted)]'}`} />
              <span>
                {totalConnectedWorkers} {totalConnectedWorkers === 1 ? 'worker' : 'workers'}
                {totalConnectedWorkers > 0 ? ` · ${shardedWorkerCount} sharded` : ''}
                {verifyingWorkerCount > 0 ? (
                  <span className="text-amber-500 dark:text-amber-400">
                    {' '}
                    · {verifyingWorkerCount} verifying
                  </span>
                ) : null}
              </span>
            </button>

            <button
              type="button"
              onClick={handleConnectUsb}
              disabled={connectingUsb}
              title="Re-scan & attach USB-C Android workers"
              className="hidden lg:inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] hover:bg-[var(--surface-2)] text-xs text-[var(--text-secondary)] transition-colors disabled:opacity-50"
            >
              <Usb className={`w-3.5 h-3.5 ${connectingUsb ? 'animate-pulse text-emerald-500' : ''}`} />
              <span>{connectingUsb ? 'Scanning...' : 'USB Sync'}</span>
            </button>

            {engineStatus.running ? (
              <button
                type="button"
                onClick={handleStopEngine}
                title="Stop inference engine and free RAM"
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-rose-500/30 bg-rose-500/10 hover:bg-rose-500/20 text-rose-600 dark:text-rose-400 text-xs font-medium transition-colors"
              >
                <Square className="w-3 h-3 fill-current" />
                <span className="hidden sm:inline">Stop</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() => handleApplyAndReload(true)}
                title="Start engine with active model"
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition-colors shadow-xs"
              >
                <Play className="w-3 h-3 fill-current" />
                <span className="hidden sm:inline">Start</span>
              </button>
            )}

            <button
              type="button"
              onClick={cycleThemeMode}
              aria-label={`Theme: ${themeMode}`}
              title={`Theme: ${themeMode} (click to change)`}
              className="p-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] text-[var(--text-secondary)] hover:bg-[var(--surface-2)] transition-colors shrink-0"
            >
              {isDarkTheme ? <Sun className="w-4 h-4 text-amber-400" /> : <Moon className="w-4 h-4 text-slate-600" />}
            </button>
          </div>
        </header>

        {/* Mobile Compact Nav Bar (<md) */}
        <nav
          aria-label="Mobile navigation"
          className="md:hidden shrink-0 flex items-center gap-1 px-3 py-1.5 border-b border-[var(--border-subtle)] bg-[var(--surface-1)] overflow-x-auto"
        >
          {navItems.map((item) => {
            const active = item.id === 'cluster' ? isClusterView : activeTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => selectPrimaryNav(item.id)}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium whitespace-nowrap shrink-0 transition-colors ${
                  active
                    ? 'bg-[var(--accent-soft)] text-[var(--accent)]'
                    : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'
                }`}
              >
                {item.icon}
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>

        {!coordinatorReachable && (
          <div
            role="alert"
            className="px-4 py-2 border-b border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-300 text-xs"
          >
            Coordinator unreachable — showing data as of{' '}
            {lastSuccessAt ? new Date(lastSuccessAt).toLocaleTimeString() : 'never'}.
          </div>
        )}

        {/* Main Workspace Canvas */}
        <main className="flex-1 min-h-0 max-w-7xl w-full mx-auto px-4 sm:px-6 py-5 overflow-y-auto">
          {/* Keep ChatTab mounted across tab switches inside a memoized container with a stable key */}
          <ChatStatePersister
            key={STABLE_CHAT_PERSISTER_KEY}
            visible={activeTab === 'chat'}
            activeModel={activeModel}
            plan={plan}
            engineStatus={engineStatus}
            upstreamUrl={upstreamUrl}
            defaultAgentToolsEnabled={settings.engine.agentToolsEnabled}
            onUpstreamConnected={handleUpstreamConnected}
            onEngineLiveDetected={refreshState}
            onOpenLoadConfig={handleOpenLoadConfig}
            onOpenModels={() => setActiveTab('models')}
            onStopEngine={handleStopEngine}
            messages={chatMessages}
            onMessagesChange={setChatMessages}
            streamStatus={chatStreamStatus}
            onStreamStatusChange={setChatStreamStatus}
            onClearChatCache={handleClearChatCache}
            sessions={chatSessions}
            activeSessionId={activeSessionId}
            onSelectSession={handleSelectChatSession}
            onNewSession={handleNewChatSession}
            onRenameSession={handleRenameChatSession}
            onDeleteSession={handleDeleteChatSession}
          />

          {isClusterView && (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="inline-flex items-center gap-1 p-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)]">
                  <button
                    type="button"
                    onClick={() => setClusterSubTab('topology')}
                    className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-xs font-medium transition-colors ${
                      clusterSubTab === 'topology'
                        ? 'bg-[var(--accent-soft)] text-[var(--accent)]'
                        : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'
                    }`}
                  >
                    <Network className="w-3.5 h-3.5" />
                    <span>Topology &amp; Sharding</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setClusterSubTab('nodes')}
                    className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-xs font-medium transition-colors ${
                      clusterSubTab === 'nodes'
                        ? 'bg-[var(--accent-soft)] text-[var(--accent)]'
                        : 'text-[var(--text-muted)] hover:text-[var(--text-primary)]'
                    }`}
                  >
                    <PanelLeft className="w-3.5 h-3.5" />
                    <span>Nodes &amp; Tuning</span>
                  </button>
                </div>
                <span className="text-xs font-mono-num text-[var(--text-muted)]">
                  {totalConnectedWorkers} connected · {shardedWorkerCount} active in plan
                  {verifyingWorkerCount > 0 ? (
                    <span className="text-amber-500 dark:text-amber-400">
                      {' '}
                      · {verifyingWorkerCount} verifying
                    </span>
                  ) : null}
                </span>
              </div>

              {clusterSubTab === 'topology' ? (
                <ClusterVisualizerTab
                  plan={plan}
                  activeModel={activeModel}
                  connectedWorkers={connectedWorkers}
                  liveHardware={liveHardware}
                  engineStatus={engineStatus}
                  masterHardware={masterHardware}
                  simulationConfig={isRustProductionRuntime ? undefined : simulationConfig}
                  vmLabProcesses={isRustProductionRuntime ? [] : vmLabProcesses}
                  lastVmVerificationReport={
                    isRustProductionRuntime ? null : lastVmVerificationReport
                  }
                  onVerifyVmLab={isRustProductionRuntime ? undefined : handleVerifyVmLab}
                  onUpdateSimulation={isRustProductionRuntime ? undefined : handleUpdateSimulation}
                  onRefresh={refreshHardware}
                  onAutoBalance={() => handleApplyAndReload(true)}
                  onStopAndFree={handleStopEngine}
                  onConnectUsb={handleConnectUsb}
                  onOpenModels={() => setActiveTab('models')}
                />
              ) : (
                <StarClusterDashboard
                  activeModel={activeModel}
                  availableModels={availableModels}
                  onSelectModel={handleSelectModel}
                  tuningAdvice={tuningAdvice}
                  plan={plan}
                  liveHardware={liveHardware}
                  connectedWorkers={connectedWorkers}
                  engineStatus={engineStatus}
                  configDirty={configDirty}
                  simulationConfig={isRustProductionRuntime ? undefined : simulationConfig}
                  vmLabProcesses={isRustProductionRuntime ? [] : vmLabProcesses}
                  lastVmVerificationReport={
                    isRustProductionRuntime ? null : lastVmVerificationReport
                  }
                  onVerifyVmLab={isRustProductionRuntime ? undefined : handleVerifyVmLab}
                  onUpdateSimulation={isRustProductionRuntime ? undefined : handleUpdateSimulation}
                  onRescanDevices={refreshHardware}
                  onOpenModels={() => setActiveTab('models')}
                  onOpenLoadConfig={() => setLoadConfigOpen(true)}
                  onOpenChat={() => setActiveTab('chat')}
                  onAutoTune={handleAutoTune}
                  onApplyAndReload={handleApplyAndReload}
                  onStopEngine={handleStopEngine}
                />
              )}
            </div>
          )}

          {activeTab === 'models' && (
            <ModelsHubPage
              activeModel={activeModel}
              plan={plan}
              onActivateModel={handleSelectModel}
              onOpenLoadConfig={() => setLoadConfigOpen(true)}
            />
          )}

          {activeTab === 'connect' && (
            <ApiHarnessConnectPage
              activeModel={activeModel}
              liveHardware={liveHardware}
              engineStatus={engineStatus}
              plan={plan}
              tuningConfig={tuningConfig}
              tuningAdvice={tuningAdvice}
              onAutoTune={handleAutoTune}
            />
          )}

          {activeTab === 'settings' && (
            <>
              {showMigratedBanner && (
                <div className="mb-4 flex items-start justify-between gap-3 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-4 py-2.5 text-xs text-emerald-800 dark:text-emerald-300">
                  <span>
                    Existing preferences were migrated into the unified settings store.
                  </span>
                  <button
                    type="button"
                    className="shrink-0 font-medium underline underline-offset-2"
                    onClick={() => {
                      dismissMigrationBanner();
                      setShowMigratedBanner(false);
                    }}
                  >
                    Dismiss
                  </button>
                </div>
              )}
              <SettingsPage settings={settings} onChange={updateSettings} serverVersion={serverVersion} />
            </>
          )}
        </main>
      </div>

      {/* Model Load Config & Hot-Reload Drawer */}
      <ModelLoadConfigDrawer
        open={loadConfigOpen}
        model={activeModel}
        config={tuningConfig}
        plan={plan}
        engineStatus={engineStatus}
        tuningAdvice={tuningAdvice}
        configDirty={configDirty}
        onUpdateConfig={handleUpdateConfig}
        onApplyAndReload={handleApplyAndReload}
        onResetDefaults={handleResetDefaults}
        onClose={handleCloseLoadConfig}
        onOpenModels={() => setActiveTab('models')}
      />
      <ConnectModal />
    </div>
  );
}

export default App;
