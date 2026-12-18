import {
  BackendOsTarget,
  BackendTuningConfig,
  ContextLengthOption,
  GgufModelPreset,
  KvCacheQuantOption,
  NodeAccelerationProfile,
  PlannedStarNode,
  StarClusterPlan,
  TunedOsBackendProfile,
} from '../types/starCluster';

export const ALLOWED_STOCK_LLAMA_CPP_FLAGS = new Set([
  '-m',
  '--model',
  '--mmproj',
  '--alias',
  '--host',
  '--port',
  '-c',
  '--ctx-size',
  '-ngl',
  '--n-gpu-layers',
  '--tensor-split',
  '--rpc',
  '--jinja',
  '-fa',
  '--flash-attn',
  '-ctk',
  '--cache-type-k',
  '-ctv',
  '--cache-type-v',
  '--kv-unified',
  '-nkvo',
  '--slot-save-path',
  '-ot',
  '-t',
  '--threads',
  '-tb',
  '--threads-batch',
  '-b',
  '--batch-size',
  '-ub',
  '--ubatch-size',
  '--cont-batching',
  '--cache-reuse',
  '--cache-ram',
  '-cram',
  '-lm',
  '--load-mode',
  '-lzm',
  '--lazy-mode',
  '--moe-cache-mib',
  '--moe-cache-cpu-share',
  '--mlock',
  '--spec-type',
  '--spec-draft-n-max',
  '--spec-draft-n-min',
  '--spec-draft-p-min',
  '--spec-ngram-simple-size-m',
  '--spec-ngram-mod-n-max',
  '--spec-ngram-mod-n-min',
  '--spec-ngram-mod-n-match',
  '-ngld',
  '--spec-draft-ngl',
  '-devd',
  '--spec-draft-device',
  '--model-draft',
  '--lora',
  '--lora-scaled',
  '--lookup-cache-static',
  '-no-kvu',
  '--no-kv-unified',
  '--ctx-shift',
  '-np',
  '--parallel',
  '-dev',
  '-sm',
  '--reasoning-budget',
  '--no-reasoning-preserve',
]);

export function validateStockLlamaFlags(args: string[]): { ok: boolean; invalidFlag?: string } {
  for (const token of args) {
    if (token.startsWith('-')) {
      const flagName = token.split(/\s+/)[0];
      if (!ALLOWED_STOCK_LLAMA_CPP_FLAGS.has(flagName)) {
        return { ok: false, invalidFlag: flagName };
      }
    }
  }
  return { ok: true };
}

export function isNativeTernaryQuant(quant?: string): boolean {
  return /^(TQ1|TQ2|BITNET)/i.test((quant || '').trim());
}

export function isImportanceMatrixQuant(quant?: string): boolean {
  return /^(IQ1|IQ2|IQ3|IQ4)/i.test((quant || '').trim());
}

export function isLegacyDesktopGpuName(gpuName?: string, vramTotalMb = 0): boolean {
  const lower = (gpuName || '').toLowerCase();
  if (
    /gtx\s*(7\d\d|8\d\d|9\d\d|10\d\d|1650)|quadro\s*(k|m|p)\d+|mx\s*[12345]\d\d|rx\s*(4\d\d|5\d\d)|vega|radeon\s*r[579]|uhd\s*graphics|hd\s*graphics|iris\s*(plus|xe|pro)|gt\s*\d+/i.test(
      lower
    )
  ) {
    return true;
  }
  return vramTotalMb > 0 && vramTotalMb <= 4300;
}

export function classifyNodeAccelerationProfile(node: {
  platform: string;
  osType: string;
  backendDriver: string;
  vramTotalMb?: number;
  vramFreeMb: number;
  vulkanSupported?: boolean;
}): NodeAccelerationProfile {
  const vramTotal = node.vramTotalMb ?? node.vramFreeMb ?? 0;
  const driver = node.backendDriver || '';
  const lower = driver.toLowerCase();

  if (node.platform === 'Android') {
    const forceCpu = /fallback|neon|cpu/i.test(driver) || node.vulkanSupported === false;
    const isVulkan12Ok =
      !forceCpu &&
      (node.vulkanSupported === true || /vulkan\s*1\.[23]/i.test(driver));
    if (isVulkan12Ok) {
      return {
        tier: 'vulkan_fp16',
        tierBadge: 'Vulkan 1.2+ Mobile FP16',
        badgeLabel: 'Vulkan 1.2+ Mobile FP16',
        activeBackend: driver.includes('Vulkan') ? driver : 'Vulkan 1.3 FP16 GPU',
        gpuProbed: true,
        gpuEligible: true,
        isLegacyGpu: false,
        fallbackActive: false,
        fallbackReason: 'Verified Vulkan >= 1.2 + VK_KHR_16bit_storage + 256B PushConstants',
        isaExtensions: ['ARMv8.2-A NEON', 'ASIMDDP', 'FP16'],
        recommendedUbatch: 128,
        forceNkvo: false,
      };
    }
    const hasDotProd = /dotprod|asimddp|v8\.2|v8\.6|g78|619|740/i.test(lower);
    const hasI8mm = /i8mm|v8\.6|gen\s*[23]/i.test(lower);
    const isa = [
      'ARMv8.0-A NEON',
      ...(hasDotProd ? ['ASIMDDP'] : []),
      ...(hasI8mm ? ['i8mm'] : []),
    ];
    return {
      tier: 'cpu_neon_avx_fallback',
      tierBadge: 'ARM NEON CPU Fallback',
      badgeLabel: 'ARM NEON CPU Fallback',
      activeBackend: hasI8mm
        ? 'ARMv8.6 NEON + i8mm (CPU Fallback)'
        : hasDotProd
          ? 'ARMv8.2 NEON + ASIMDDP (CPU Fallback)'
          : 'ARMv8.0-A NEON (CPU Fallback)',
      gpuProbed: true,
      gpuEligible: false,
      isLegacyGpu: true,
      fallbackActive: true,
      fallbackReason:
        'Mobile GPU lacks Vulkan 1.2 / VK_KHR_16bit_storage -> GPU disabled, pinned to ARM NEON big cores',
      isaExtensions: isa,
      recommendedUbatch: 64,
      forceNkvo: true,
    };
  }

  const hasGpu = vramTotal > 0 && !/^cpu/i.test(lower);
  if (!hasGpu) {
    return {
      tier: 'cpu_neon_avx_fallback',
      tierBadge: 'CPU AVX2 / OpenBLAS',
      badgeLabel: 'CPU AVX2 / OpenBLAS',
      activeBackend: node.osType === 'windows' ? 'CPU AVX2' : 'CPU OpenBLAS / AVX2',
      gpuProbed: false,
      gpuEligible: false,
      isLegacyGpu: false,
      fallbackActive: true,
      fallbackReason: 'No discrete/supported GPU detected -> multi-threaded AVX2 CPU execution',
      isaExtensions: ['AVX2', 'FMA', 'F16C'],
      recommendedUbatch: 128,
      forceNkvo: true,
    };
  }

  if (isLegacyDesktopGpuName(driver, vramTotal)) {
    return {
      tier: 'legacy_gpu_safe',
      tierBadge: 'Legacy GPU Safe Mode',
      badgeLabel: 'Legacy GPU Safe Mode',
      activeBackend: driver.includes('Safe') ? driver : `${driver} (Legacy Safe · -nkvo)`,
      gpuProbed: true,
      gpuEligible: true,
      isLegacyGpu: true,
      fallbackActive: true,
      fallbackReason: `Legacy/Low-VRAM GPU (${vramTotal} MB) -> 15% WDDM reserve, -nkvo CPU KV offload, ubatch=128 to prevent TDR reset`,
      isaExtensions: ['CUDA / Vulkan Legacy', 'AVX2'],
      recommendedUbatch: 128,
      forceNkvo: true,
    };
  }

  const isCudaOrRocm = /cuda|rocm|rtx|radeon\s*rx\s*[6789]\d\d\d|a100|h100|l40/i.test(lower);
  const badge = isCudaOrRocm ? 'CUDA / ROCm dGPU' : 'Vulkan 1.3 FP16';
  return {
    tier: isCudaOrRocm ? 'cuda_rocm_dgpu' : 'vulkan_fp16',
    tierBadge: badge,
    badgeLabel: badge,
    activeBackend: driver,
    gpuProbed: true,
    gpuEligible: true,
    isLegacyGpu: false,
    fallbackActive: false,
    fallbackReason: 'Full FP16 hardware acceleration with FlashAttention enabled',
    isaExtensions: isCudaOrRocm
      ? ['CUDA 12.6 / TensorCore', 'AVX2']
      : ['Vulkan 1.3 FP16', 'AVX2'],
    recommendedUbatch: 256,
    forceNkvo: false,
  };
}

export function createDefaultBackendTuningConfig(
  model: GgufModelPreset,
  defaultGpuAssist: boolean = false
): BackendTuningConfig {
  const isNativeTernary = isNativeTernaryQuant(model.quant);
  const rawCtx = model.contextLengthDefault ?? 4096;
  const defaultCtx: ContextLengthOption =
    model.architecture === 'Ternary'
      ? (Math.min(rawCtx, 4096) as ContextLengthOption)
      : rawCtx > 8192
        ? ((model.architecture === 'MoE' && model.sizeMb >= 9000) || model.totalParamsB >= 20
            ? 4096
            : 8192)
        : rawCtx;

  return {
    windowsAccelerator: 'CUDA 12.6',
    linuxAccelerator: 'CUDA 12.6',
    contextLength: defaultCtx,
    kvCacheQuant: model.sizeMb > 12000 || model.totalParamsB >= 14 ? 'q8_0' : 'f16',
    enableFlashAttn: !isNativeTernary,
    moeCpuOffload: model.architecture === 'MoE',
    windowsNoMmap: !(model.lazyEngramMb && model.lazyEngramMb > 0) && model.sizeMb <= 20000,
    linuxMlock: false,
    linuxNumaInterleave: true,
    enableContextShift: true,
    contBatching: true,
    gpuOffloadLayers: null,
    gpuAssist: defaultGpuAssist,
    manualTensorSplit: '',
    speculativeMode: model.hasNativeMtp ? 'native_mtp' : 'off',
    draftModelPath: '',
    draftSpecType: 'auto',
    specNgramModNMatch: null,
    draftMaxTokens: model.hasNativeMtp ? 3 : 8,
    loraAdapters: [],
    lazyMode: model.lazyEngramMb && model.lazyEngramMb > 0 ? 'on' : undefined,
    moeCacheMib: null,
    moeCacheCpuShare: null,
    threadsBatch: null,
    cacheReuse: 256,
    kvUnified: true,
    noKvOffload: null, // auto (-nkvo on <=4GB GPUs at >=8K ctx or f16 KV)
    slotSavePath: '',
    forceNoMmap: null, // auto (>=1.15x pool margin)
    threads: null,
    batchSize: model.architecture === 'Ternary' || model.sizeMb >= 10000 ? 512 : 1024,
    ubatchSize:
      model.architecture === 'MoE' && model.sizeMb >= 9000
        ? 16
        : model.totalParamsB >= 65
          ? 128
          : 256,
    enableJinja: true,
    mmprojPath: model.mmprojPath ?? '',
  };
}

export function estimateKvCacheMb(
  layers: number,
  contextLength: ContextLengthOption,
  kvQuant: KvCacheQuantOption,
  totalParamsB: number,
  headCountKv?: number,
  headDim = 128
): number {
  const bytesPerElem = kvQuant === 'f16' ? 2.0 : kvQuant === 'q8_0' ? 1.0625 : 0.5625;
  if (headCountKv && headCountKv > 0) {
    const exactMb = (layers * 2 * headCountKv * headDim * contextLength * bytesPerElem) / (1024 * 1024);
    return Math.max(64, Math.round(exactMb));
  }
  const gqaScale = totalParamsB >= 50 ? 0.55 : totalParamsB >= 20 ? 0.42 : 0.3;
  const mb = Math.round(((layers * contextLength * gqaScale * bytesPerElem) / 1024) * 0.42);
  return Math.max(64, mb);
}

export function buildTunedOsBackendProfile(
  os: BackendOsTarget,
  model: GgufModelPreset,
  plan: StarClusterPlan,
  config: BackendTuningConfig
): TunedOsBackendProfile {
  const isWindows = os === 'windows';
  const targetNode: PlannedStarNode | undefined =
    plan.nodes.find((n) => n.osType === os) ??
    plan.nodes.find((n) => n.role === 'Master') ??
    plan.nodes[0];

  const vramFreeMb = targetNode?.safeVramMb ?? 0;
  const ramFreeMb = targetNode?.safeRamMb ?? 8192;
  const physicalCores = targetNode?.physicalCores ?? 8;
  const recommendedThreads =
    config.threads && config.threads > 0
      ? config.threads
      : Math.max(2, Math.min(16, isWindows ? Math.min(physicalCores, 12) : physicalCores));
  const recommendedThreadsBatch =
    config.threadsBatch && config.threadsBatch > 0
      ? config.threadsBatch
      : recommendedThreads;

  const accelerator = isWindows ? config.windowsAccelerator : config.linuxAccelerator;
  const usesGpu = !accelerator.startsWith('CPU');
  const kvCacheMb = plan.kvCacheTotalMb;

  const isNativeTernary = isNativeTernaryQuant(model.quant);
  const mbPerLayer = model.sizeMb / Math.max(1, model.layers);
  const effectiveLayerMb =
    model.architecture === 'Ternary'
      ? mbPerLayer * (isNativeTernary ? 1.18 : 1.06)
      : mbPerLayer;
  const wddmOrDriverReserve = isWindows ? 512 : 256;
  const effectiveVramKv = plan.autoNkvo ? 0 : Math.min(kvCacheMb, 1536);
  const mmprojReserve = model.mmprojSizeMb ?? 0;
  const gpuBudgetMb = usesGpu
    ? Math.max(0, vramFreeMb - effectiveVramKv - mmprojReserve - wddmOrDriverReserve)
    : 0;
  const autoNgl =
    model.architecture === 'Ternary' && !usesGpu
      ? 0
      : Math.min(model.layers, Math.max(0, Math.floor(gpuBudgetMb / Math.max(1, effectiveLayerMb))));
  const gpuOffloadLayers =
    config.gpuOffloadLayers !== null && config.gpuOffloadLayers !== undefined
      ? Math.max(0, Math.min(model.layers, config.gpuOffloadLayers))
      : autoNgl;

  const batchSize = config.batchSize ?? (usesGpu ? (model.architecture === 'Ternary' ? 512 : 1024) : 512);
  const ubatchSize = config.ubatchSize ?? 256;

  const workerRpcAddrs = plan.nodes
    .filter((n) => n.role === 'Worker' && n.allocatedLayers > 0 && !n.pruned)
    .map((n) => `${n.ip || '127.0.0.1'}:${n.rpcPort || 50052}`);

  const modelFileSlug = `${model.name.toLowerCase().replace(/[^a-z0-9.-]+/g, '-')}.${model.quant}.gguf`;
  const targetModelArg = model.isLocal && model.localPath ? model.localPath : `./models/${modelFileSlug}`;
  const effectiveMmproj = config.mmprojPath?.trim() || model.mmprojPath || '';
  const useFlashAttn = Boolean(config.enableFlashAttn && usesGpu && !isNativeTernary);
  // Quantized V-cache requires FlashAttention in stock llama.cpp; keep V-cache f16 when FA is off.
  const effectiveCtv: KvCacheQuantOption = useFlashAttn
    ? (config.kvCacheQuantV ?? config.kvCacheQuant)
    : 'f16';

  const cliFlags: string[] = [
    `-m "${targetModelArg}"`,
    `--host 0.0.0.0`,
    `--port 8080`,
    `-c ${config.contextLength}`,
    `-t ${recommendedThreads}`,
    `--threads-batch ${recommendedThreadsBatch}`,
    `-ngl ${gpuOffloadLayers}`,
    `-b ${batchSize}`,
    `-ub ${ubatchSize}`,
    `-ctk ${config.kvCacheQuant}`,
    `-ctv ${effectiveCtv}`,
  ];

  if (effectiveMmproj) {
    cliFlags.push(`--mmproj "${effectiveMmproj}"`);
  }
  if (config.enableJinja !== false) {
    cliFlags.push('--jinja');
  }
  if (useFlashAttn) {
    cliFlags.push('-fa on');
  }
  const asymmetricQ4Kv = effectiveCtv === 'q4_0' || config.kvCacheQuant === 'q4_0';
  if (config.kvUnified !== false && !asymmetricQ4Kv) {
    cliFlags.push('--kv-unified');
  } else {
    cliFlags.push('--no-kv-unified');
  }
  if (workerRpcAddrs.length > 0) {
    cliFlags.push('--cache-ram 0');
  }
  if (plan.autoNkvo) {
    cliFlags.push('-nkvo');
  }
  if (config.slotSavePath && config.slotSavePath.trim().length > 0) {
    cliFlags.push(`--slot-save-path "${config.slotSavePath.trim()}"`);
  }
  if (config.moeCpuOffload && model.architecture === 'MoE') {
    cliFlags.push('-ot ".ffn_.*_exps.=CPU"');
  }
  const lazyMode =
    config.lazyMode ?? (model.lazyEngramMb && model.lazyEngramMb > 0 ? 'on' : undefined);
  if (plan.useNoMmap) {
    cliFlags.push('-lm none');
  } else if (lazyMode) {
    cliFlags.push('-lm mmap');
    cliFlags.push(`-lzm ${lazyMode}`);
  }
  if (config.moeCacheMib && config.moeCacheMib > 0 && config.moeCpuOffload && model.architecture === 'MoE') {
    cliFlags.push(`--moe-cache-mib ${config.moeCacheMib}`);
    if (config.moeCacheCpuShare !== null && config.moeCacheCpuShare !== undefined) {
      cliFlags.push(`--moe-cache-cpu-share ${config.moeCacheCpuShare.toFixed(2)}`);
    }
  }
  if (workerRpcAddrs.length > 0) {
    cliFlags.push(`--rpc ${workerRpcAddrs.join(',')}`);
  }
  if (plan.tensorSplit.length > 1) {
    cliFlags.push(`--tensor-split ${plan.tensorSplitCsv}`);
  }
  if (config.contBatching !== false) {
    cliFlags.push('--cont-batching');
  }
  if ((config.cacheReuse ?? 256) > 0 && workerRpcAddrs.length === 0) {
    cliFlags.push(`--cache-reuse ${config.cacheReuse ?? 256}`);
  }
  if (config.speculativeMode === 'native_mtp' && workerRpcAddrs.length === 0) {
    cliFlags.push(config.specStackNgramMod ? '--spec-type draft-mtp,ngram-mod' : '--spec-type draft-mtp');
    cliFlags.push(`--spec-draft-n-max ${config.draftMaxTokens ?? 3}`);
  } else if (config.speculativeMode === 'prompt_lookup') {
    cliFlags.push('--spec-type ngram-mod');
    cliFlags.push(`--spec-ngram-mod-n-max ${config.draftMaxTokens ?? 8}`);
  } else if (config.speculativeMode === 'external_draft' && config.draftModelPath?.trim()) {
    const draftPath = config.draftModelPath.trim();
    cliFlags.push(`--model-draft "${draftPath}"`);
    const draftName = draftPath.split(/[\\/]/).pop()?.toLowerCase() ?? '';
    const requestedType = config.draftSpecType ?? 'auto';
    const resolvedType = requestedType === 'auto'
      ? draftName.includes('dflash') ? 'draft-dflash' : null
      : requestedType;
    if (resolvedType) {
      cliFlags.push(`--spec-type ${resolvedType}${config.specStackNgramMod ? ',ngram-mod' : ''}`);
    } else if (config.specStackNgramMod) {
      cliFlags.push('--spec-type draft-simple,ngram-mod');
    }
    cliFlags.push(`--spec-draft-n-max ${config.draftMaxTokens ?? 8}`);
  } else if (workerRpcAddrs.length > 0 && config.contextLength >= 8192 && config.executionTopology !== 'replica_pool') {
    cliFlags.push('--spec-type ngram-mod');
    cliFlags.push(`--spec-ngram-mod-n-max ${Math.min(16, Math.max(4, config.draftMaxTokens ?? 8))}`);
  }
  const ngramModActive = cliFlags.some(
    (flag) => flag.startsWith('--spec-type ') && flag.slice('--spec-type '.length).split(',').includes('ngram-mod')
  );
  if (ngramModActive && config.specNgramModNMatch != null) {
    const nMatch = Math.min(1024, Math.max(1, Math.trunc(config.specNgramModNMatch)));
    cliFlags.push(`--spec-ngram-mod-n-match ${nMatch}`);
  }
  const loraAdapters = config.loraAdapters ?? [];
  const loraAdaptersValid = loraAdapters.every((adapter) => {
    const path = adapter.path.trim();
    const scale = adapter.scale ?? 1;
    return path.length > 0
      && !path.includes(',')
      && Number.isFinite(scale)
      && scale > 0
      && (scale === 1 || !path.includes(':'));
  });
  if (loraAdaptersValid) {
    for (const adapter of loraAdapters) {
      const path = adapter.path.trim();
      const scale = adapter.scale ?? 1;
      cliFlags.push(scale === 1 ? `--lora "${path}"` : `--lora-scaled "${path}:${scale}"`);
    }
  }

  const envVars: Array<{ key: string; value: string; reason: string }> = isWindows
    ? [
        {
          key: 'GGML_CUDA_NO_PINNED',
          value: ramFreeMb < 16384 ? '1' : '0',
          reason: 'Prevents WDDM pinned host allocation pressure on <= 16 GB Windows hosts',
        },
        {
          key: 'OMP_WAIT_POLICY',
          value: 'PASSIVE',
          reason: 'Prevents OpenMP spin-wait contention with WDDM compositor',
        },
      ]
    : [
        {
          key: 'GGML_CUDA_ENABLE_UNIFIED_MEMORY',
          value: '0',
          reason: 'Enforces strict VRAM cap without slow PCIe thrashing',
        },
        {
          key: 'MALLOC_ARENA_MAX',
          value: '2',
          reason: 'Reduces glibc heap fragmentation during multi-node shard loading',
        },
      ];

  const binaryName = isWindows ? '.\\bin\\llama-server.exe' : './bin/llama-server';
  const launchCommand = isWindows
    ? `${binaryName} ${cliFlags.join(' ')}`
    : `${config.linuxNumaInterleave ? 'numactl --interleave=all ' : ''}${binaryName} ${cliFlags.join(' ')}`;

  const scriptFileName = isWindows ? 'run-silica-win.ps1' : 'run-silica-linux.sh';

  const scriptContent = isWindows
    ? [
        `# Silica Cluster Windows Tuned Backend (${model.name})`,
        `# Stock llama.cpp v1.0.0 | Accelerator: ${accelerator} | WDDM Guard: -${wddmOrDriverReserve} MB`,
        `$ErrorActionPreference = "Stop"`,
        ...envVars.map((e) => `$env:${e.key} = "${e.value}"  # ${e.reason}`),
        ``,
        `# Or launch via pure-Rust clusterd master: .\\clusterd.exe master`,
        `$proc = Start-Process -FilePath "${binaryName}" -ArgumentList '${cliFlags.join(' ')}' -PassThru -NoNewWindow`,
        `$proc.PriorityClass = [System.Diagnostics.ProcessPriorityClass]::High`,
        `Write-Host "Silica Cluster OpenAI API running at http://127.0.0.1:8080/v1 (PID $($proc.Id))"`,
        `$proc.WaitForExit()`,
      ].join('\n')
    : [
        `#!/usr/bin/env bash`,
        `# Silica Cluster Linux Tuned Backend (${model.name})`,
        `# Stock llama.cpp v1.0.0 | Accelerator: ${accelerator}`,
        `set -euo pipefail`,
        ``,
        ...envVars.map((e) => `export ${e.key}="${e.value}" # ${e.reason}`),
        ``,
        `# Or launch via pure-Rust clusterd: ./clusterd --auto`,
        `exec ${launchCommand}`,
      ].join('\n');

  const optimizations: string[] = [
    plan.useNoMmap
      ? `Safe RAM pool >= 1.15x model need -> --no-mmap active for zero page-fault latency.`
      : `Pool below 1.15x safety margin -> mmap streaming active to guarantee zero OOM.`,
    plan.autoNkvo
      ? `CPU KV offload (-nkvo) active to protect <= 4 GB VRAM at ${config.contextLength.toLocaleString()} context.`
      : `Unified KV cache (--kv-unified, ${config.kvCacheQuant.toUpperCase()}, ${kvCacheMb} MB) with persistent prefix slots.`,
    effectiveMmproj
      ? `Vision projector (--mmproj) pinned strictly on Master host.`
      : `Stock --jinja tool-calling & reasoning_content streaming enabled.`,
  ];

  return {
    os,
    title: isWindows ? 'Windows Native Backend (llama.cpp v1.0.0)' : 'Linux Native Backend (llama.cpp v1.0.0)',
    accelerator,
    recommendedThreads,
    gpuOffloadLayers,
    vramSafetyReserveMb: wddmOrDriverReserve,
    ramSafetyReserveMb: 1024,
    batchSize,
    ubatchSize,
    kvCacheMb,
    contextShiftEnabled: config.enableContextShift !== false,
    expectedTokPerSec: plan.estimatedClusterTokPerSec,
    envVars,
    cliFlags,
    launchCommand,
    scriptFileName,
    scriptContent,
    optimizations,
  };
}
