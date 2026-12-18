export type ThermalState = 'COOL' | 'WARN' | 'SHED_25' | 'EMERGENCY_OFFLOAD';

export type ClusterTierCode = 'S' | 'A' | 'B' | 'C';

export type ClusterMode = 'LIVE_CLUSTER' | 'LOCAL_DEVICE' | 'VIRTUAL_4NODE';

export type GgufArchitecture = 'MoE' | 'Ternary' | 'TurboQuant' | 'Looped' | 'Dense';

export type SpeculativeMode = 'off' | 'native_mtp' | 'prompt_lookup' | 'external_draft';

export type DraftSpecType = 'auto' | 'draft-simple' | 'draft-dflash';

export interface LoraAdapterConfig {
  path: string;
  scale: number;
}

export type NegotiatedProtocol = 'v11_hmac' | 'v10_legacy' | 'webgpu' | 'local_ipc';

export type WorkerLoadPhase =
  | 'idle'
  | 'preparing'
  | 'loading'
  | 'verifying'
  | 'ready'
  | 'failed'
  | 'unloading';

export type WorkerVerificationStatus = 'verified' | 'unverified' | 'failed';

export interface WorkerVerificationMetrics {
  verified: boolean;
  computeLatencyMs: number;
  checksum: string;
  rpcReachable: boolean;
  assignedLayers: number;
  layerStart: number;
  layerEnd: number;
}

export interface WorkerLoadState {
  assignmentEpoch: number;
  modelFingerprint: string;
  engineFingerprint: string;
  modelId: string;
  phase: WorkerLoadPhase;
  layerStart: number;
  layerEnd: number;
  assignedLayers: number;
  residentShardMb: number;
  diskCacheMb: number;
  residentLayersVerified: boolean;
  nativeRpcReady: boolean;
  verificationStatus?: WorkerVerificationStatus | string | null;
  computeLatencyMs?: number | null;
  computeChecksum?: string | null;
  errorCode?: string | null;
  errorDetail?: string | null;
  updatedAtMs: number;
}

export interface WorkerControlRequest {
  assignmentEpoch: number;
  modelFingerprint: string;
  engineFingerprint: string;
  modelId: string;
  layerStart: number;
  layerEnd: number;
  assignedLayers: number;
  expectedMb: number;
  useNoMmap?: boolean;
  reason?: string;
}

export interface WorkerStatusResponse {
  ok: boolean;
  status?: string;
  nodeId: string;
  controlPort?: number | null;
  verificationStatus?: string | null;
  verification?: WorkerVerificationMetrics | null;
  loadState: WorkerLoadState;
}

export interface ConnectedDeviceInfo {
  id: string;
  model: string;
  platform: 'Android' | 'Linux' | 'Windows' | 'Edge ARM' | 'WebGPU' | 'Other';
  transport: string;
  safeCapMb: number;
  totalRamMb?: number;
  availableRamMb?: number;
  vramMb?: number;
  vramFreeMb?: number;
  storageTotalMb?: number;
  storageFreeMb?: number;
  computeTflops?: number;
  rttMs?: number;
  pktLossPct?: number;
  bandwidthMbps?: number;
  tempC?: number;
  internalTempC?: number;
  batteryTempC?: number;
  cpuUsagePct?: number;
  gpuUsagePct?: number;
  bigCores?: number;
  ip?: string;
  rpcPort?: number;
  lastHeartbeatMs?: number;
  handshakeVerified?: boolean;
  negotiatedProtocol?: NegotiatedProtocol;
  controlPort?: number | null;
  loadState?: WorkerLoadState | null;
  bandwidthMeasured?: boolean;
  rpcNativeReady?: boolean;
  vulkanSupported?: boolean;
  activeBackend?: string;
  isOnline?: boolean;
  isWorkerRunning?: boolean;
  workerStatus?: 'Running' | 'Not Installed' | 'Stopped' | 'Offline';
}

export type CompatibilitySeverity = 'blocker' | 'warning';

export interface CompatibilityIssue {
  code: string;
  severity: CompatibilitySeverity;
  title: string;
  detail: string;
  nodeId?: string | null;
}

export interface CompatibilityReport {
  compatible: boolean;
  blockers: CompatibilityIssue[];
  warnings: CompatibilityIssue[];
  checkedAtMs: number;
}

export type ClusterLinkType =
  | 'Local'
  | 'Thunderbolt 4 / USB4'
  | 'Ethernet 10G'
  | 'Ethernet 2.5G'
  | 'Ethernet 1G Switch'
  | 'USB-C 3.2 SuperSpeed'
  | 'USB-C Tunnel'
  | 'USB RNDIS'
  | 'Wi-Fi Direct P2P'
  | 'Wi-Fi 5GHz'
  | 'Wi-Fi LAN'
  | 'Wi-Fi 2.4GHz'
  | 'Wi-Fi 2.4GHz Rescue'
  | 'WebGPU Browser';

export type NodeAccelerationTier =
  | 'cuda_rocm_dgpu'
  | 'vulkan_fp16'
  | 'legacy_gpu_safe'
  | 'cpu_neon_avx_fallback';

export interface NodeAccelerationProfile {
  tier: NodeAccelerationTier;
  tierBadge: string;
  badgeLabel?: string;
  activeBackend: string;
  gpuProbed: boolean;
  gpuEligible: boolean;
  isLegacyGpu: boolean;
  fallbackActive: boolean;
  fallbackReason: string;
  isaExtensions: string[];
  recommendedUbatch: number;
  forceNkvo: boolean;
}

export interface ClusterSimulationConfig {
  enabled: boolean;
  scenarioId:
    | 'live_host'
    | '3vm_baseline_android_linux'
    | 'flagship_70b_6android_1linux'
    | 'extreme_120b_10android_2linux'
    | 'legacy_4gb_rescue'
    | 'crowded_24ghz_stress'
    | 'custom';
  androidCount: number; // 0..10 Android workers
  linuxWorkerCount: number; // 0..3 Linux workers
  transportMix:
    | 'auto_mixed'
    | 'wired_switch_usb'
    | 'thunderbolt_ethernet_usb'
    | 'wifi_5ghz_mesh'
    | 'crowded_24ghz_rescue'
    | 'wifi_24ghz_rescue';
  masterGpuProfile: 'auto' | 'cuda_12gb' | 'legacy_pascal_4gb' | 'igpu_2gb' | 'cpu_only';
  androidGpuPolicy: 'auto_vulkan_or_neon' | 'force_neon_cpu' | 'force_cpu_neon';
  simulatedTempOffsetC: number;
  liveVmSupervisorActive?: boolean;
}

export interface VmLabProcessInfo {
  id: string;
  label: string;
  role: 'LinuxWorker' | 'AndroidWorker' | 'UpstreamEngine' | 'RogueSpoof';
  platform: 'Linux' | 'Android';
  ip: string;
  port: number;
  pid: number | null;
  isolationMode: 'linux_namespace_unshare' | 'os_subprocess';
  linkType: ClusterLinkType;
  handshakeVerified: boolean;
  measuredRttMs: number;
  measuredBwMbps: number;
  backendDriver: string;
  status: 'RUNNING' | 'STOPPED' | 'REJECTED_502';
}

export interface VmVerificationStageResult {
  stage: number;
  title: string;
  status: 'PASS' | 'FAIL';
  durationMs: number;
  detail: string;
  metrics?: Record<string, string | number>;
}

export interface VmLabVerificationReport {
  timestamp: string;
  overallPassed: boolean;
  passedStages: number;
  totalStages: number;
  isolationMode: string;
  activeVmCount: number;
  stages: VmVerificationStageResult[];
}

export interface NodeNetworkAudit {
  nodeId: string;
  label: string;
  role: 'Master' | 'Worker';
  ip: string;
  rpcPort: number;
  linkType: ClusterLinkType;
  transportPriorityRank: number;
  rttP50Ms: number;
  rttP95Ms: number;
  jitterMs: number;
  bandwidthMbps: number;
  pktLossPct: number;
  airtimeCollisionPenaltyPct: number;
  estimatedHandoffMs: number;
  tcpNodelayActive: boolean;
  keepAliveIntervalSec: number;
  linkGrade:
    | 'EXCELLENT_USB_ETH'
    | 'GOOD_WIFI_5G'
    | 'DEGRADED_WIFI_24G'
    | 'CRITICAL_HIGH_LOSS';
  recommendation: string;
}

export interface ClusterNetworkAuditReport {
  hostIp: string;
  overallGrade: 'OPTIMAL' | 'GOOD' | 'DEGRADED' | 'CRITICAL';
  bottleneckNodeId: string | null;
  estimatedPipelineLatencyPenaltyPct: number;
  totalHandoffLatencyMsPerToken: number;
  wifi24GhzNodeCount: number;
  airtimeCollisionMultiplier: number;
  recommendedUbatchSize: number;
  nodes: NodeNetworkAudit[];
  recommendations: string[];
  summary?: {
    totalNodes: number;
    clusterRating: string;
    avgRttMs?: number;
  };
}

export interface LiveHardwareProbe {
  platform: 'windows' | 'linux' | 'darwin';
  osLabel: string;
  hostname?: string;
  hostIp?: string;
  totalRamMb: number;
  availableRamMb: number;
  vramMb: number;
  gpuName?: string;
  cpuModel: string;
  cores: number;
  bigCores?: number;
  cpuTempC?: number;
  gpuTempC?: number;
  cpuUsagePct?: number;
  gpuUsagePct?: number;
  storageTotalMb?: number;
  storageFreeMb?: number;
  connectedDevices: ConnectedDeviceInfo[];
  verifiedWorkers?: Array<{
    node_id: string;
    label?: string;
    ip?: string;
    rpc_port?: number;
    ggml_rpc_port?: number;
    native_rpc_ready?: boolean;
    rtt_p95_ms?: number;
    bandwidth_mbps?: number;
  }>;
  host?: {
    storage_total_mb?: number;
    storage_free_mb?: number;
    total_ram_mb?: number;
    available_ram_mb?: number;
  };
}

export type ModelPresetId =
  | 'small-1.5b'
  | 'moe-30b'
  | 'ternary-27b'
  | 'dense-32b'
  | 'dense-70b-iq2'
  | 'coder-72b-iq3'
  | 'dense-70b'
  | 'flagship-120b-iq2'
  | 'custom-hf';

export type ContextLengthOption = 2048 | 4096 | 8192 | 16384 | 32768 | 65536 | 131072 | 262144;
export type KvCacheQuantOption = 'f16' | 'q8_0' | 'q4_0';
export type BackendOsTarget = 'windows' | 'linux';

export type WindowsAccelerator = 'CUDA 12.6' | 'Vulkan 1.3' | 'DirectML' | 'CPU AVX2';
export type LinuxAccelerator = 'CUDA 12.6' | 'ROCm 6.3' | 'Vulkan 1.3' | 'CPU OpenBLAS';

export interface LayerMemoryProfile {
  layerIndex: number;
  attentionMb: number;
  ffnOrExpertMb: number;
  totalWeightMb: number;
  kvCacheMb: number;
  isMoeLayer: boolean;
}

export interface GgufModelPreset {
  id: string;
  name: string;
  quant: string;
  architecture: GgufArchitecture;
  sizeMb: number;
  layers: number;
  totalParamsB: number;
  activeParamsB: number;
  contextLengthDefault: ContextLengthOption;
  maxContextLength?: number;
  hfRepo: string;
  hfUrl: string;
  summary: string;
  tags?: string[];
  isLocal?: boolean;
  localPath?: string;
  inspectOnly?: boolean;
  // Extended GGUF model-card & vision fields
  rawArchitecture?: string;
  expertCount?: number;
  expertUsedCount?: number;
  headCount?: number;
  headCountKv?: number;
  embeddingLength?: number;
  hasChatTemplate?: boolean;
  hasNativeMtp?: boolean;
  vocabSize?: number;
  vocabHash?: string;
  mmprojPath?: string | null;
  mmprojSizeMb?: number;
  masterPinnedOverheadMb?: number;
  lazyEngramMb?: number;
  lazyEngramExternal?: boolean;
  suggestedDrafts?: string[];
  perLayerProfiles?: LayerMemoryProfile[];
}

export const GGUF_MODEL_PRESETS: GgufModelPreset[] = [
  {
    id: 'small-1.5b',
    name: 'Qwen2.5-1.5B-Instruct',
    quant: 'Q4_K_M',
    architecture: 'Dense',
    sizeMb: 1150,
    layers: 28,
    totalParamsB: 1.54,
    activeParamsB: 1.54,
    contextLengthDefault: 8192,
    maxContextLength: 32768,
    hfRepo: 'Qwen/Qwen2.5-1.5B-Instruct-GGUF',
    hfUrl: 'https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF',
    summary: '1.15 GB · 28 layers · Ultra-lightweight edge & multi-device model',
    tags: ['small', 'fast', 'edge'],
    hasChatTemplate: true,
    headCount: 12,
    headCountKv: 2,
    embeddingLength: 1536,
    vocabSize: 151936,
    vocabHash: 'a91f4d20c3b81e04',
  },
  {
    id: 'moe-30b',
    name: 'Qwen3-30B-A3B MoE',
    quant: 'Q4_K_M',
    architecture: 'MoE',
    sizeMb: 18500,
    layers: 48,
    totalParamsB: 30.5,
    activeParamsB: 3.3,
    contextLengthDefault: 32768,
    maxContextLength: 131072,
    hfRepo: 'Qwen/Qwen3-30B-A3B-GGUF',
    hfUrl: 'https://huggingface.co/Qwen/Qwen3-30B-A3B-GGUF',
    summary: '18.5 GB · 48 layers · 3.3B active / 30.5B total Sparse MoE',
    tags: ['moe', 'chat', 'reasoning'],
    expertCount: 128,
    expertUsedCount: 8,
    headCount: 32,
    headCountKv: 4,
    embeddingLength: 2048,
    hasChatTemplate: true,
    hasNativeMtp: true,
    vocabSize: 151936,
    vocabHash: 'a91f4d20c3b81e04',
  },
  {
    id: 'ternary-27b',
    name: 'BitNet b1.58 Ternary',
    quant: 'TQ1_0',
    architecture: 'Ternary',
    sizeMb: 6400,
    layers: 36,
    totalParamsB: 27.0,
    activeParamsB: 27.0,
    contextLengthDefault: 4096,
    maxContextLength: 65536,
    hfRepo: 'microsoft/BitNet-b1.58-2B-4T-gguf',
    hfUrl: 'https://huggingface.co/microsoft/BitNet-b1.58-2B-4T-gguf',
    summary: '6.4 GB · 36 layers · Compact 1.58-bit TQ1_0 weights',
    tags: ['ternary', 'edge', 'cpu'],
    hasChatTemplate: true,
    headCount: 32,
    headCountKv: 8,
    embeddingLength: 4096,
    vocabSize: 128256,
    vocabHash: '3e80b2917f01c41a',
  },
  {
    id: 'dense-32b',
    name: 'Qwen2.5-Coder-32B Dense',
    quant: 'Q4_K_M',
    architecture: 'Dense',
    sizeMb: 19800,
    layers: 64,
    totalParamsB: 32.5,
    activeParamsB: 32.5,
    contextLengthDefault: 32768,
    maxContextLength: 131072,
    hfRepo: 'Qwen/Qwen2.5-Coder-32B-Instruct-GGUF',
    hfUrl: 'https://huggingface.co/Qwen/Qwen2.5-Coder-32B-Instruct-GGUF',
    summary: '19.8 GB · 64 layers · Dense coding & tool-calling model',
    tags: ['coding', 'dense', 'tools'],
    hasChatTemplate: true,
    headCount: 40,
    headCountKv: 8,
    embeddingLength: 5120,
    vocabSize: 152064,
    vocabHash: '84c710f29a5e6b31',
  },
  {
    id: 'dense-70b-iq2',
    name: 'Llama-3.3-70B-Instruct (IQ2_XXS)',
    quant: 'IQ2_XXS',
    architecture: 'Dense',
    sizeMb: 19200,
    layers: 80,
    totalParamsB: 70.6,
    activeParamsB: 70.6,
    contextLengthDefault: 8192,
    maxContextLength: 131072,
    hfRepo: 'bartowski/Llama-3.3-70B-Instruct-GGUF',
    hfUrl: 'https://huggingface.co/bartowski/Llama-3.3-70B-Instruct-GGUF',
    summary: '19.2 GB · 80 layers · 2.06 bpw I-Matrix quant · Fits across 16 GB PC + 3–6 Android/Linux nodes',
    tags: ['dense', '70b', 'multi-node', 'imatrix'],
    hasChatTemplate: true,
    headCount: 64,
    headCountKv: 8,
    embeddingLength: 8192,
    vocabSize: 128256,
    vocabHash: '3e80b2917f01c41a',
  },
  {
    id: 'coder-72b-iq3',
    name: 'Qwen2.5-72B-Instruct (IQ3_XS)',
    quant: 'IQ3_XS',
    architecture: 'Dense',
    sizeMb: 29800,
    layers: 80,
    totalParamsB: 72.7,
    activeParamsB: 72.7,
    contextLengthDefault: 16384,
    maxContextLength: 131072,
    hfRepo: 'Qwen/Qwen2.5-72B-Instruct-GGUF',
    hfUrl: 'https://huggingface.co/Qwen/Qwen2.5-72B-Instruct-GGUF',
    summary: '29.8 GB · 80 layers · 3.3 bpw coding & reasoning flagship · Span PC + Linux + 4–8 Android nodes',
    tags: ['coding', '72b', 'multi-node', 'tools'],
    hasChatTemplate: true,
    headCount: 64,
    headCountKv: 8,
    embeddingLength: 8192,
    vocabSize: 152064,
    vocabHash: '84c710f29a5e6b31',
  },
  {
    id: 'dense-70b',
    name: 'Llama-3.3-70B-Instruct',
    quant: 'Q4_K_M',
    architecture: 'Dense',
    sizeMb: 40500,
    layers: 80,
    totalParamsB: 70.6,
    activeParamsB: 70.6,
    contextLengthDefault: 16384,
    maxContextLength: 131072,
    hfRepo: 'bartowski/Llama-3.3-70B-Instruct-GGUF',
    hfUrl: 'https://huggingface.co/bartowski/Llama-3.3-70B-Instruct-GGUF',
    summary: '40.5 GB · 80 layers · Multi-node flagship cluster model',
    tags: ['dense', 'reasoning', 'multi-node'],
    hasChatTemplate: true,
    headCount: 64,
    headCountKv: 8,
    embeddingLength: 8192,
    vocabSize: 128256,
    vocabHash: '3e80b2917f01c41a',
  },
  {
    id: 'flagship-120b-iq2',
    name: 'Qwen3-120B-Instruct (IQ2_XXS)',
    quant: 'IQ2_XXS',
    architecture: 'Dense',
    sizeMb: 34600,
    layers: 88,
    totalParamsB: 120.4,
    activeParamsB: 120.4,
    contextLengthDefault: 8192,
    maxContextLength: 131072,
    hfRepo: 'Qwen/Qwen3-120B-Instruct-GGUF',
    hfUrl: 'https://huggingface.co/Qwen/Qwen3-120B-Instruct-GGUF',
    summary: '34.6 GB · 88 layers · Ultra-scale 120B model impossible on single PC; pools 6–10 Android + Linux nodes',
    tags: ['120b', 'flagship', 'multi-node', 'imatrix'],
    hasChatTemplate: true,
    headCount: 96,
    headCountKv: 8,
    embeddingLength: 8192,
    vocabSize: 152064,
    vocabHash: '84c710f29a5e6b31',
  },
];

export interface ThermalLimits {
  androidWarnC: number;
  androidShedC: number;
  androidCritC: number;
  cpuWarnC: number;
  cpuShedC: number;
  cpuCritC: number;
  gpuWarnC: number;
  gpuShedC: number;
  gpuCritC: number;
  cooldownHysteresisC: number;
  cooldownHoldSecs: number;
}

export const DEFAULT_THERMAL_LIMITS: ThermalLimits = {
  androidWarnC: 42.0,
  androidShedC: 45.0,
  androidCritC: 48.0,
  cpuWarnC: 75.0,
  cpuShedC: 82.0,
  cpuCritC: 88.0,
  gpuWarnC: 78.0,
  gpuShedC: 83.0,
  gpuCritC: 87.0,
  cooldownHysteresisC: 5.0,
  cooldownHoldSecs: 30,
};

export interface ThermalStatus {
  state: ThermalState;
  capacityScale: number;
  reason: string;
  cooldownRemainingS: number;
}

export type NodeOsType = 'windows' | 'linux' | 'android' | 'edge-arm' | 'webgpu';

export interface StarClusterNode {
  nodeId: string;
  label: string;
  role: 'Master' | 'Worker';
  platform: 'Desktop' | 'Android' | 'Edge ARM' | 'WebGPU';
  osType: NodeOsType;
  ip: string;
  rpcPort?: number;
  ggmlRpcPort?: number;
  backendDriver: string;
  linkType: ClusterLinkType;
  totalRamMb: number;
  availableRamMb: number;
  safeRamMb?: number;
  vramFreeMb: number;
  vramTotalMb?: number;
  batteryDischargePctPerHr?: number;
  memBwGbps: number;
  computeTflops: number;
  physicalCores: number;
  rttMs: number;
  jitterMs?: number;
  pktLossPct: number;
  bandwidthMbps?: number;
  tempC: number;
  cpuUsagePct?: number;
  gpuUsagePct?: number;
  storageTotalMb?: number;
  storageFreeMb?: number;
  handshakeVerified?: boolean;
  negotiatedProtocol?: NegotiatedProtocol;
  controlPort?: number | null;
  loadState?: WorkerLoadState | null;
  bandwidthMeasured?: boolean;
  rpcNativeReady?: boolean;
  vulkanSupported?: boolean;
  accelerationProfile?: NodeAccelerationProfile;
  transportPriorityRank?: number;
  heartbeatAgeS?: number;
  vmPid?: number | null;
  vmIsolationMode?: string;
  isConnected: boolean;
  statusNote?: string;
}

export interface PlannedStarNode extends StarClusterNode {
  safeRamMb: number;
  safeVramMb: number;
  effectiveCapMb: number;
  score: number;
  thermalStatus: ThermalStatus;
  allocatedMb: number;
  allocatedLayers: number;
  layerStart: number;
  layerEnd: number;
  activeParamsB: number;
  totalParamsB: number;
  kvCacheMb: number;
  estimatedTokPerSec: number;
  nglLayers: number;
  tuningFlags: string[];
  sharePct: number;
  pruned?: boolean;
  pruneReason?: string | null;
  statusNote: string;
  placementScore?: number;
  handoffCount?: number;
  estimatedHandoffMs?: number;
  ramBoostTier?: string | null;
  secondaryCpuRpcAddr?: string | null;
  loadState?: WorkerLoadState | null;
}

export interface TierAllocation {
  tierId: string;
  nodeId: string;
  label: string;
  devId: string;
  role: 'dgpu' | 'igpu' | 'cpu' | 'worker_gpu' | 'worker_cpu' | string;
  layerCount: number;
  layerStart?: number | null;
  layerEnd?: number | null;
  allocMb: number;
  safeCapMb: number;
  tensorSplitPct: number;
}

export type FitVerdict = 'Fast' | 'Best Fit' | 'Streaming' | 'Does Not Fit' | 'Degraded Fallback';

export interface StarClusterPlan {
  tierCode: ClusterTierCode;
  tierLabel: string;
  masterId: string;
  fitVerdict: FitVerdict;
  fitsInMemory?: boolean;
  fitsSafely?: boolean;
  doesNotFitReason?: string | null;
  overflowMb?: number;
  degradedFallback?: boolean;
  degradedReason?: string | null;
  modelFingerprint?: string;
  engineFingerprint?: string;
  topologyFingerprint?: string;
  assignmentEpoch?: number;
  workerEndpoints?: string[];
  invariantErrors?: string[];
  unassignedLayers?: number;
  totalSafePoolMb: number;
  totalVramPoolMb: number;
  neededMb: number;
  kvCacheTotalMb: number;
  effectiveContext?: number;
  estimatedHandoffMs?: number;
  coveragePct: number;
  masterOnlySafePoolMb?: number;
  masterOnlyCoveragePct?: number;
  masterCanFitSolo?: boolean;
  activeAndroidCount?: number;
  activeLinuxWorkerCount?: number;
  wifi24GhzRescueActive?: boolean;
  recommendedUbatchSize?: number;
  overallThermalState: ThermalState;
  planExplanation?: string;
  estimatedClusterTokPerSec: number;
  lazyEngramMb?: number;
  activeParamsPerTokenB: number;
  totalParamsB: number;
  nodes: PlannedStarNode[];
  tensorSplit: number[];
  tensorSplitLabel: string;
  tensorSplitCsv: string;
  useNoMmap: boolean;
  mmapStreaming: boolean;
  autoNkvo: boolean;
  masterMmprojPath?: string | null;
  deviceListArg?: string | null;
  tierAllocations?: TierAllocation[];
  compatibility?: CompatibilityReport | null;
  cliArgs: string[];
  emaLearnedRuns?: number;
}

export type ExecutionTopology =
  | 'auto'
  | 'solo_master'
  | 'sharded_rpc_layer'
  | 'replica_pool';

export interface BackendTuningConfig {
  windowsAccelerator: WindowsAccelerator;
  linuxAccelerator: LinuxAccelerator;
  contextLength: ContextLengthOption;
  kvCacheQuant: KvCacheQuantOption;
  kvCacheQuantV?: KvCacheQuantOption | null;
  enableFlashAttn: boolean;
  reasoningMode?: 'auto' | 'off' | 'on';
  moeCpuOffload: boolean;
  windowsNoMmap: boolean;
  linuxMlock: boolean;
  linuxNumaInterleave: boolean;
  enableContextShift?: boolean;
  contBatching?: boolean;
  // LM Studio / Unsloth / Long-Agent controls
  gpuOffloadLayers?: number | null;
  gpuAssist?: boolean;
  manualTensorSplit?: string;
  speculativeMode?: SpeculativeMode;
  draftModelPath?: string;
  draftSpecType?: DraftSpecType | null;
  specNgramModNMatch?: number | null;
  draftMaxTokens?: number;
  specStackNgramMod?: boolean;
  specDraftPMin?: number | null;
  loraAdapters?: LoraAdapterConfig[];
  cacheReuse?: number;
  kvUnified?: boolean;
  noKvOffload?: boolean | null; // null = auto (-nkvo on <=4GB GPUs at >=32K ctx)
  slotSavePath?: string;
  forceNoMmap?: boolean | null; // null = smart >=1.15x switch
  threads?: number | null;
  batchSize?: number;
  ubatchSize?: number;
  enableJinja?: boolean;
  executionTopology?: ExecutionTopology;
  routerMode?: boolean;
  modelsDir?: string;
  lazyMode?: 'on' | 'auto' | 'off';
  moeCacheMib?: number | null;
  moeCacheCpuShare?: number | null;
  threadsBatch?: number | null;
  mmprojPath?: string;
  binaryPath?: string;
}

export interface TunedOsBackendProfile {
  os: BackendOsTarget;
  title: string;
  accelerator: string;
  recommendedThreads: number;
  gpuOffloadLayers: number;
  vramSafetyReserveMb: number;
  contextShiftEnabled?: boolean;
  ramSafetyReserveMb: number;
  batchSize: number;
  ubatchSize: number;
  kvCacheMb: number;
  expectedTokPerSec: number;
  envVars: Array<{ key: string; value: string; reason: string }>;
  cliFlags: string[];
  launchCommand: string;
  scriptFileName: string;
  scriptContent: string;
  optimizations: string[];
}

export interface QuantVariantOption {
  quant: string;
  sizeMb: number;
  bpw: number;
}

export interface HfCatalogModel {
  id: string;
  hfRepo: string;
  hfUrl: string;
  name: string;
  author: string;
  architecture: GgufArchitecture;
  totalParamsB: number;
  activeParamsB: number;
  layers: number;
  defaultQuant: string;
  sizeMb: number;
  quantOptions: QuantVariantOption[];
  contextLengthDefault: ContextLengthOption;
  downloads: number;
  likes: number;
  tags: string[];
  summary: string;
  source: 'curated' | 'huggingface';
  metadataEstimated?: boolean;
}

export interface EngineRuntimeStatus {
  running: boolean;
  draining: boolean;
  activeTurns: number;
  upstreamUrl: string | null;
  serverType: 'llama-server' | 'ollama' | 'lm-studio' | 'offline';
  hasMmproj: boolean;
  mmprojPath?: string | null;
  lastEvent: string;
  stderrTail?: string;
  cliArgs?: string[];
  activeRpcEndpoints?: string[];
  rpcFallbackActive?: boolean;
  rpcFallbackReason?: string | null;
  lastError?: string | null;
  detectedLlamaBin?: string | null;
  reloadProgressPct?: number;
}

export interface LearnedEmaProfile {
  runs: number;
  emaTokPerSec: number;
  emaTtftMs: number;
  emaPeakVramMb: number;
  emaLinkBandwidthMbps?: number;
  emaLinkRttMs?: number;
  measuredSamples?: number;
  recommendedBatch: number;
  recommendedUbatch: number;
  learnedKvOffload: boolean;
  nodeEfficiency: Record<string, number>;
  throttleEvents: number;
  oomEvents: number;
  lastUpdatedEpochS: number;
}

export interface ConnectedWorkerInfo {
  nodeId: string;
  label: string;
  platform: string;
  osType: string;
  ip: string;
  rpcPort: number;
  ggmlRpcPort?: number | null;
  linkType: string;
  totalRamMb: number;
  availableRamMb: number;
  vramTotalMb: number;
  vramFreeMb: number;
  memBwGbps: number;
  computeTflops: number;
  bandwidthMbps: number;
  rttMs: number;
  pktLossPct: number;
  cpuUsagePct?: number;
  gpuUsagePct?: number;
  backendType?: string | null;
  connectionStatus?: 'online' | 'reconnecting';
  handshakeVerified: boolean;
  negotiatedProtocol?: NegotiatedProtocol;
  controlPort?: number | null;
  loadState?: WorkerLoadState | null;
  bandwidthMeasured?: boolean;
  nativeRpcReady?: boolean;
  heartbeatAgeS: number;
  swapTotalMb?: number;
  swapFreeMb?: number;
  ramBoostBonusMb?: number;
  ramBoostEnabled?: boolean;
  ramBoostTier?: string | null;
  secondaryCpuRpcPort?: number | null;
  secondaryCpuSafeCapMb?: number;
  workerVmSwapMb?: number;
  recentLmkKill?: boolean;
}

export interface LocalGpuDeviceInfo {
  devId: string;
  name: string;
  isDiscrete: boolean;
  totalMb: number;
  freeMb: number;
}

export interface MasterHardwareSummary {
  hostname: string;
  gpuName?: string | null;
  localGpus?: LocalGpuDeviceInfo[];
  cpuCores: number;
  bigCores: number;
  totalRamMb: number;
  availableRamMb: number;
  vramTotalMb: number;
  vramFreeMb: number;
  cpuUsagePct: number;
  gpuUsagePct: number;
  cpuTempC: number;
  gpuTempC: number;
}

export interface RuntimeClusterSnapshot {
  activeModel: GgufModelPreset;
  clusterMode: ClusterMode;
  tuningConfig: BackendTuningConfig;
  masterHardware?: MasterHardwareSummary | null;
  plan: StarClusterPlan;
  upstreamBaseUrl: string;
  engineStatus?: EngineRuntimeStatus;
  learnedProfile?: LearnedEmaProfile | null;
  tuningAdvice?: ClusterTuningAdvice | null;
  connectedWorkers?: ConnectedWorkerInfo[];
  assignmentEpoch?: number;
  simulationConfig?: ClusterSimulationConfig;
  vmLabProcesses?: VmLabProcessInfo[];
  lastVmVerificationReport?: VmLabVerificationReport | null;
  updatedAt?: string;
}

export interface NodeBenchmarkEntry {
  nodeId: string;
  label: string;
  role: 'Master' | 'Worker';
  platform: string;
  transport: string;
  rttMs: number;
  layersAssigned: number;
  layerRange: string;
  allocatedMb: number;
  safeCapMb: number;
  promptEvalTokPerSec: number;
  generationTokPerSec: number;
  ttftMs: number;
  bandwidthGbps: number;
  status: 'Measured Live' | 'Hardware Micro-Bench' | 'Pruned';
}

export interface ClusterBenchmarkResult {
  id: string;
  timestamp: string;
  modelId: string;
  modelName: string;
  quant: string;
  architecture: GgufArchitecture;
  mode: 'live_engine' | 'hardware_microbench';
  promptTokens: number;
  generatedTokens: number;
  durationMs: number;
  ttftMs: number;
  clusterPromptTokPerSec: number;
  clusterGenTokPerSec: number;
  speculativeSpeedup: number;
  speculativeDraftK: number;
  speculativeAcceptanceRate: number;
  activeNodesCount: number;
  nodes: NodeBenchmarkEntry[];
  note: string;
}

export interface DiagnosticCheckItem {
  id: string;
  index: number;
  name: string;
  status: 'pass' | 'warn' | 'fail';
  summary: string;
  detail: string;
  remediation?: string;
}

export interface DiagnosticSentinelReport {
  timestamp: string;
  overallStatus: 'healthy' | 'degraded' | 'critical';
  passedCount: number;
  totalChecks: number;
  checks: DiagnosticCheckItem[];
}

export interface WifiDirectQrPayload {
  version: 'SILICA_P2P_V1' | 'SILICA_PAIR_V2';
  ssid: string;
  passphrase: string;
  endpoint: string;
  authHashHex: string;
  crc8Hex: string;
  rawPayload: string;
  matrix: boolean[][];
  matrixSize: number;
  svg: string;
  matrix21x21: boolean[][];
  pairingCode?: string;
  expiresAtEpochS?: number;
  ttlSeconds?: number;
  singleUse?: boolean;
}

export interface TuningAdviceItem {
  id: string;
  severity: 'critical' | 'warning' | 'optimal';
  title: string;
  detail: string;
  impact: string;
  patch?: Partial<BackendTuningConfig>;
}

export interface TemperatureMetricsInput {
  tempC: number;
  internalTempC?: number;
  batteryTempC?: number;
  thermalHeadroom?: number;
  isMobile?: boolean;
}

export interface AdaptiveLoadFactorResult {
  /** Normalized concurrency multiplier in [0.0, 1.0]: 1.0 at <=40°C, strictly capped above 40°C. */
  adaptiveLoadFactor: number;
  /** Peak effective temperature (°C) across ingested device/internal/battery sensors. */
  effectiveTempC: number;
  /** True whenever effectiveTempC > 40.0°C and worker concurrency is actively capped. */
  concurrencyCapped: boolean;
  /** Maximum worker concurrency (threads) permitted after applying Adaptive Load Factor. */
  concurrencyCap: number;
  /** Uncapped base worker concurrency before thermal scaling. */
  baseConcurrency: number;
  /** Thermal scaling band. */
  band: 'nominal' | 'warm_cap' | 'hot_throttle' | 'critical_shed';
  /** Human-readable explanation of the calculated Adaptive Load Factor. */
  reason: string;
}

export interface WorkerAutoConfigRecommendation {
  nodeId: string;
  label: string;
  recommendedThreads: number;
  recommendedSafeRamPct: number;
  recommendedContextTokens?: number;
  loadAllocationScale?: number;
  adaptiveLoadFactor: number;
  concurrencyCap: number;
  concurrencyCapped: boolean;
  effectiveTempC: number;
  threadPriority?: 'high' | 'normal' | 'low';
  preferGpu: boolean;
  assignedLayers: number;
  layerStart: number;
  layerEnd: number;
  allocatedMb: number;
  thermalPolicy: 'performance' | 'balanced' | 'cooldown';
  reason: string;
}

export interface ClusterTuningAdvice {
  healthScore: number;
  summary: string;
  items: TuningAdviceItem[];
  autoTunePatch: Partial<BackendTuningConfig>;
  workerConfigs: Record<string, WorkerAutoConfigRecommendation>;
  clusterAdaptiveLoadFactor: number;
  hasActionableChanges: boolean;
}

// ============================================================================
// Shared Cluster Coordinator API Request, Response, Parameter & Query Contracts
// ============================================================================

export type EmptyRouteParams = Record<string, string | string[]>;

export interface IdRouteParams extends Record<string, string | string[]> {
  id: string | string[];
}

export interface LocalModelsQuery extends Record<string, string | string[] | undefined> {
  dir?: string;
}

export interface HfModelsQuery extends Record<string, string | string[] | undefined> {
  q?: string;
}

export interface ChatSessionsQuery extends Record<string, string | string[] | undefined> {
  modelId?: string;
}

export interface BenchmarksQuery extends Record<string, string | string[] | undefined> {
  modelId?: string;
}

export interface EngineReloadQuery extends Record<string, string | string[] | undefined> {
  wait?: string;
}

export interface ApiErrorResponse {
  ok?: false;
  error: string;
  compatibility?: CompatibilityReport;
  plan?: StarClusterPlan;
  rolledBack?: boolean;
}

export interface HealthResponse {
  ok: true;
  status: 'ok';
  service: string;
  version: string;
  runtime?: string;
  rpcProtocolVersion?: number;
  bootId?: string;
  timestamp: string;
  engineRunning?: boolean;
  draining?: boolean;
  activeTurns?: number;
}

export interface ClusterBeaconResponse {
  ok: true;
  service: string;
  protocolVersion: number;
  handshakeVersion?: number;
  rpcPort: number;
  rpcPortBase: number;
  masterPort: number;
}

export interface VersionResponse {
  version: string;
  buildSha: string;
  runtime?: string;
}

export type CoordinatorSettingsMap = Record<string, unknown>;

export interface SettingsGetResponse {
  ok: true;
  path: string;
  settings: CoordinatorSettingsMap;
}

export interface SettingsUpdateResponse {
  ok: true;
  path?: string;
  settings: CoordinatorSettingsMap;
}

export interface ClusterStateUpdateRequest {
  upstreamBaseUrl?: string;
  clusterMode?: ClusterMode;
  tuningConfig?: Partial<BackendTuningConfig>;
}

export interface ClusterStateUpdateResponse {
  ok: true;
  snapshot: RuntimeClusterSnapshot;
}

export interface WorkerRegisterRequest {
  id?: string;
  nodeId?: string;
  workerId?: string;
  workerKind?: string;
  label?: string;
  ip?: string;
  rpcPort?: number;
  ggmlRpcPort?: number;
  platform?: string;
  osType?: string;
  linkType?: ClusterLinkType;
  totalRamMb?: number;
  availableRamMb?: number;
  safeCapMb?: number;
  safeRamPercentOverride?: number;
  vramMb?: number;
  vramTotalMb?: number;
  vramFreeMb?: number;
  storageTotalMb?: number;
  storageFreeMb?: number;
  memBwGbps?: number;
  computeTflops?: number;
  bigCores?: number;
  rttMs?: number;
  pktLossPct?: number;
  linkBandwidthMbps?: number;
  bandwidthMbps?: number;
  tempC?: number;
  cpuUsagePct?: number;
  gpuUsagePct?: number;
  backendDriver?: string;
  backendType?: string;
  activeBackend?: string;
  vulkanSupported?: boolean;
  nativeRpcReady?: boolean;
  ggmlRpcOpcodeReady?: boolean;
  controlPort?: number;
  loadState?: WorkerLoadState;
  shedLayers?: boolean;
}

export interface WorkerRegisterResponse {
  ok: true;
  nodeId: string;
  handshakeVerified: boolean;
  negotiatedProtocol?: NegotiatedProtocol;
  controlPort?: number | null;
  loadState?: WorkerLoadState | null;
  probeRttMs: number;
  probeBwMbps: number;
  assignmentEpoch: number;
  assignedLayers: number;
  layerStart: number;
  layerEnd: number;
  allocatedMb: number;
  recommendedConfig: WorkerAutoConfigRecommendation | null;
  snapshot: RuntimeClusterSnapshot;
}

export interface WorkerUnregisterRequest {
  id?: string;
  nodeId?: string;
}

export interface WorkerUnregisterResponse {
  ok: true;
  removed: boolean;
  snapshot: RuntimeClusterSnapshot;
}

export type ClusterSimulateRequest = Partial<ClusterSimulationConfig>;

export interface ClusterSimulateResponse {
  ok: true;
  simulationConfig: ClusterSimulationConfig;
  snapshot: RuntimeClusterSnapshot;
}

export interface VmLabStatusResponse {
  ok: true;
  isolationMode: 'linux_namespace_unshare' | 'os_subprocess';
  processes: VmLabProcessInfo[];
  lastVerificationReport: VmLabVerificationReport | null;
  snapshot: RuntimeClusterSnapshot;
}

export interface VmLabVerifyResponse {
  ok: boolean;
  report: VmLabVerificationReport;
  snapshot: RuntimeClusterSnapshot;
}

export interface ClusterConnectResponse {
  ok: true;
  connectedDevices: number;
  message: string;
}

export type TuningAutoApplyRequest = Partial<BackendTuningConfig> & {
  reloadIfRunning?: boolean;
};

export interface TuningAutoApplyResponse {
  ok: true;
  reloaded: boolean;
  degradedFallback?: boolean;
  degradedReason?: string | null;
  compatibility?: CompatibilityReport | null;
  snapshot: RuntimeClusterSnapshot;
}

export interface ModelsListResponse {
  models: GgufModelPreset[];
}

export interface ModelActivateRequest {
  model?: GgufModelPreset | Partial<GgufModelPreset> | string;
  modelId?: string;
  path?: string;
  filePath?: string;
  modelPath?: string;
}

export interface ModelActivateResponse {
  ok: true;
  message: string;
  snapshot: RuntimeClusterSnapshot;
}

export interface ModelInspectRequest {
  path?: string;
  filePath?: string;
}

export interface ModelInspectResponse {
  ok: true;
  model: GgufModelPreset;
  compatibility?: CompatibilityReport;
}

export interface LocalModelsListResponse {
  directory: string;
  models: GgufModelPreset[];
  count: number;
}

export interface HfModelsListResponse {
  models: HfCatalogModel[];
}

export interface UpstreamTestRequest {
  url?: string;
  apply?: boolean;
}

export interface UpstreamTestResponse {
  ok: true;
  upstreamUrl: string;
  models: unknown;
  snapshot: RuntimeClusterSnapshot;
}

export interface EngineReloadRequest {
  model?: GgufModelPreset | Partial<GgufModelPreset> | string;
  modelPath?: string;
  tuningConfig?: Partial<BackendTuningConfig>;
  spawnLocalBinary?: boolean;
  enforceFit?: boolean;
}

export interface ReloadJobRecord {
  id: string;
  status: 'running' | 'ok' | 'error' | 'stopped';
  phase?: 'accepted' | 'ready' | 'error' | 'stopped';
  pct: number;
  message: string;
}

export interface EngineReloadResponse {
  ok: true;
  jobId: string;
  status?: 'running' | 'ok' | 'error' | 'stopped';
  message: string;
  cliArgs: string[];
  assignmentEpoch?: number;
  degradedFallback?: boolean;
  degradedReason?: string | null;
  rolledBack?: boolean;
  compatibility?: CompatibilityReport;
  snapshot: RuntimeClusterSnapshot;
}

export interface EngineJobResponse {
  ok?: true;
  job: ReloadJobRecord;
}

export interface EngineStopResponse {
  ok: true;
  message: string;
  snapshot: RuntimeClusterSnapshot;
}

export interface BenchmarksListResponse {
  runs: ClusterBenchmarkResult[];
  history: ClusterBenchmarkResult[];
  latest: ClusterBenchmarkResult | null;
}

export interface BenchmarkRunRequest {
  modelId?: string;
  maxTokens?: number;
  prompt?: string;
}

export interface BenchmarkRunResponse {
  ok: true;
  result: ClusterBenchmarkResult;
  history: ClusterBenchmarkResult[];
}

export interface CacheLayerEntry {
  modelId: string;
  layer: number;
  bytes: number;
  sha256: string;
}

export interface CacheStatsResponse {
  ok: true;
  cacheDir: string;
  totalFiles: number;
  totalBytes: number;
  totalMb: number;
  layers: CacheLayerEntry[];
}

export interface CacheVerifyRequest {
  modelId?: string;
  layer?: number;
  start?: number;
  end?: number;
  expectedSha256?: string;
}

export interface CacheVerifyResponse {
  ok: true;
  hit?: boolean;
  sha256?: string | null;
  bytes?: number;
  cached: number[];
  missing: number[];
}

export interface CacheStoreLayerRequest {
  modelId?: string;
  layer?: number;
  hexPayload?: string;
  dataB64?: string;
}

export interface CacheStoreLayerResponse {
  ok: true;
  modelId: string;
  layer: number;
  bytes: number;
  sha256: string;
}

export interface CacheClearResponse {
  ok: true;
  removedFiles: number;
  freedBytes: number;
}

export interface WifiDirectStatusResponse {
  ok: true;
  active: boolean;
  ssid: string;
  band: string;
  connectedPeers: number;
  endpoint: string;
}

export interface WifiDirectQrResponse extends WifiDirectQrPayload {
  ok: true;
  qr: WifiDirectQrPayload;
}

export interface WifiDirectConnectRequest {
  rawPayload?: string;
  crc8Hex?: string;
}

export interface WifiDirectConnectResponse {
  ok: boolean;
  verified?: boolean;
  endpoint?: string;
  ssid?: string;
  message?: string;
  error?: string;
}

export interface HistoryProfilesResponse {
  profiles: Record<string, LearnedEmaProfile>;
}

export interface ChatAttachmentRecord {
  name: string;
  dataUrl: string;
}

export interface ToolExecutionTraceRecord {
  name: string;
  args: Record<string, unknown>;
  summary: string;
  detail?: string;
  isError?: boolean;
}

export interface ChatTurnRecord {
  id: string;
  role: 'user' | 'assistant';
  content: string;
  reasoning?: string;
  isThinkingActive?: boolean;
  images?: ChatAttachmentRecord[];
  toolTraces?: ToolExecutionTraceRecord[];
  ttftMs?: number;
  tokPerSec?: number;
  totalTokens?: number;
  isError?: boolean;
}

export interface ChatSessionSummary {
  id: string;
  modelId: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
}

export interface ChatSessionDetail extends ChatSessionSummary {
  messages: ChatTurnRecord[];
}

export interface ChatSessionsListResponse {
  sessions: ChatSessionSummary[];
}

export interface ChatSessionCreateRequest {
  modelId?: string;
  title?: string;
  messages?: ChatTurnRecord[];
}

export interface ChatSessionUpdateRequest {
  title?: string;
  messages?: ChatTurnRecord[];
}

export interface ChatSessionItemResponse {
  ok?: true;
  session: ChatSessionDetail;
}

export interface ChatSessionDeleteResponse {
  ok?: true;
  removed: boolean;
}

export interface ClusterStatusToolResponse {
  activeModel: string;
  activeWorkers: number;
  tier: ClusterTierCode;
  fitVerdict: FitVerdict;
  throughputEst: string;
  totalSafePoolMb: number;
}

export interface WebSearchToolResponse {
  results: Array<{ title: string; url: string; snippet: string }>;
}

export interface OpenAiModelEntry {
  id: string;
  object: 'model';
  created: number;
  owned_by: string;
  name: string;
}

export interface OpenAiModelsListResponse {
  object: 'list';
  data: OpenAiModelEntry[];
}

export interface OpenAiChatCompletionRequest {
  model?: string;
  messages?: unknown[];
  stream?: boolean;
  tools?: unknown[];
  temperature?: number;
  max_tokens?: number;
  [key: string]: unknown;
}

export interface OpenAiErrorResponse {
  error: {
    code: string;
    message: string;
    type: string;
  };
}

// Worker / WebGPU Node Telemetry Types (consolidated from deprecated clustering.ts)
export type ComputeBackend =
  | 'WEBGL_FP16'
  | 'WASM_SIMD'
  | 'JS_BASELINE';

export type WorkerRunState =
  | 'STOPPED'
  | 'PROBING'
  | 'RUNNING_USB'
  | 'RUNNING_WIFI'
  | 'THROTTLED_THERMAL'
  | 'SHEDDING_MEMORY';

export interface CalibrationProfile {
  isCalibrated: boolean;
  isCalibrating: boolean;
  calibratedAtLabel: string;
  performanceScore: number;
  tierLabel: string;
  recommendedSafeRamMb: number;
  recommendedThreads: number;
  recommendedBackendLabel: string;
  estimatedLayerCapacity: number;
  benchmarkDurationMs: number;
  summarySentence: string;
}

export type DiagnosticSeverity = 'OK' | 'WARNING' | 'ISSUE';

export type AutoFixAction =
  | 'AUTO_DETECT_MASTER'
  | 'RECALIBRATE_DEVICE'
  | 'START_SHARING'
  | 'SWITCH_TO_USB_SAFE_MODE'
  | 'FREE_MEMORY_AND_RESTART';

export interface DiagnosticCheck {
  id: string;
  title: string;
  statusText: string;
  plainEnglishTip: string;
  severity: DiagnosticSeverity;
  fixAction?: AutoFixAction;
}

export interface DiagnosticReport {
  overallStatus: DiagnosticSeverity;
  headline: string;
  subtext: string;
  checks: DiagnosticCheck[];
  ranAtLabel: string;
}

export interface DeviceTelemetryState {
  deviceModel: string;
  platformLabel: string;
  totalRamMb: number;
  availableRamMb: number;
  safeCapMb: number;
  bigCoreCount: number;
  totalCoreCount: number;
  cpuFeatures: string;
  webglProbePassed: boolean;
  webglRendererName: string;
  webgpuSupported: boolean;
  webgpuAdapterAvailable: boolean;
  webgpuAdapterInfo: string | null;
  webgpuReason: string;
  activeBackend: ComputeBackend;
  batteryPercent: number;
  isPluggedIn: boolean;
  temperatureCelsius: number | null;
  thermalStatusLabel: string;
  workerState: WorkerRunState;
  usbLoopbackOnly: boolean;
  bindAddress: string;
  clusterSecret: string;
  activeLayersAssigned: number;
  handshakesCompleted: number;
  lastTrimLevel: number;
  pairedMasterAddress: string;
  isScanningMaster: boolean;
  pairingQrPayload: string;
  calibration: CalibrationProfile;
  diagnosticReport: DiagnosticReport | null;
  isDiagnosing: boolean;
  developerModeEnabled: boolean;
  legacyHardwareMode: boolean;
  legacyGraphicsMode: boolean;
  graphicsTierLabel: string;
  authTokenHex: string;
  eventLogs: string[];
}
