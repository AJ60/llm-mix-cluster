#!/usr/bin/env node
import { spawn } from 'child_process';
import path from 'path';
import fs from 'fs';
import os from 'os';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

function authHeaders(): Record<string, string> {
  const token = process.env.CLUSTER_API_TOKEN?.trim();
  return token ? { Authorization: `Bearer ${token}` } : {};
}
import {
  checkLayerRangeCached,
  clearTensorCache,
  getTensorCacheStats,
} from '../src/domain/tensorCache';

const USAGE = `
========================================================================
                     SILICA CLUSTER CLI (CAKE-STYLE)
========================================================================

Usage: silica <command> [options]

Commands:
  serve                Start Silica Master gateway & web visualizer
                       Flags: --port <port> (default: 3000)
                              --cluster-key <secret>

  run                  Start lightweight worker node daemon
                       Flags: --master <ip:port> (default: http://127.0.0.1:3000)
                              --port <port> (default: 50055)
                              --cluster-key <secret>
                              --name <worker-name>

  status               Inspect live cluster topology, memory & layer sharding
                       Flags: --url <master-url> (default: http://127.0.0.1:3000)

  cache <subcommand>   Inspect or manage local flash tensor cache
                       Subcommands: stats, verify <model> <start> <end>, clear

  doctor               Run cluster health & security diagnostics
                       Flags: --master <url> (default: http://127.0.0.1:3000)
                              --full          Include network & Android checks

  test                 Run end-to-end cluster verification test suite

Examples:
  silica serve
  silica run --master <MASTER_IP>:3000 --name "Workstation-Worker"
  silica status
  silica cache stats
  silica doctor
  silica doctor --master http://192.168.1.50:3000 --full
========================================================================
`;

function parseArgs(args: string[]): Record<string, string | boolean> {
  const flags: Record<string, string | boolean> = {};
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a.startsWith('--')) {
      const key = a.slice(2);
      const next = args[i + 1];
      if (next && !next.startsWith('--')) {
        flags[key] = next;
        i++;
      } else {
        flags[key] = true;
      }
    } else if (a.startsWith('-')) {
      const key = a.slice(1);
      const next = args[i + 1];
      if (next && !next.startsWith('-')) {
        flags[key] = next;
        i++;
      } else {
        flags[key] = true;
      }
    }
  }
  return flags;
}

async function handleServe(args: string[]) {
  const flags = parseArgs(args);
  const port = String(flags.port || '3000');
  const secret = String(flags['cluster-key'] || process.env.CLUSTER_SECRET || 'clusterd-default-hmac-key');
  const isCustomSecret = secret !== 'clusterd-default-hmac-key';
  const binaryCandidates = [
    path.resolve(__dirname, '..', 'silica-core', 'target', 'release', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
    path.resolve(__dirname, '..', 'silica-core', 'target', 'debug', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
  ];
  const binaryPath = binaryCandidates.find((candidate) => fs.existsSync(candidate));
  if (!binaryPath) {
    console.error('clusterd binary not found. Build it with: cd silica-core && cargo build --release');
    process.exit(1);
  }

  console.log(`[*] Starting Silica Cluster Master (Rust) on port ${port}...`);
  console.log(`[*] Cluster Auth Key: ${isCustomSecret ? 'custom (configured)' : 'default (loopback dev only)'}`);
  console.log(`[*] Web GUI & API: http://localhost:${port}`);

  const child = spawn(binaryPath, ['--bind', '127.0.0.1', '--port', port], {
    stdio: 'inherit',
    env: {
      ...process.env,
      CLUSTER_SECRET: secret,
    },
  });

  child.on('exit', (code) => {
    process.exit(code ?? 0);
  });
}

function resolveBinaryOnPath(names: string[]): string | null {
  const pathDirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  const exts = process.platform === 'win32'
    ? (process.env.PATHEXT || '.EXE;.CMD;.BAT').split(';')
    : [''];
  for (const name of names) {
    if (fs.existsSync(name)) return path.resolve(name);
    for (const dir of pathDirs) {
      for (const ext of exts) {
        const candidate = path.join(dir, process.platform === 'win32' && !name.toLowerCase().endsWith(ext.toLowerCase()) ? `${name}${ext}` : name);
        if (fs.existsSync(candidate)) return candidate;
      }
    }
  }
  return null;
}

async function handleRun(args: string[]) {
  const flags = parseArgs(args);
  const master = String(flags.master || 'http://127.0.0.1:3000');
  const port = Number(flags.port || 50055);
  const name = String(flags.name || `Node-${process.platform}-${process.pid}`);
  const secret = String(flags['cluster-key'] || process.env.CLUSTER_SECRET || 'clusterd-default-hmac-key');

  const lanMode = Boolean(flags.lan);
  const bindHost = lanMode ? '0.0.0.0' : '127.0.0.1';
  if (lanMode && (!secret.trim() || secret === 'clusterd-default-hmac-key')) {
    console.error('Refusing --lan with default or empty --cluster-key.');
    process.exit(2);
  }

  console.log(`========================================================================`);
  console.log(`[*] Starting Silica Worker Daemon: ${name}`);
  console.log(`[*] Target Master Hub: ${master}`);
  console.log(`[*] RPC Listener     : ${bindHost}:${port} (-c persistent tensor cache enabled)`);
  console.log(`========================================================================`);

  const clusterdCandidates = [
    path.resolve(__dirname, '..', 'silica-core', 'target', 'release', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
    path.resolve(__dirname, '..', 'silica-core', 'target', 'debug', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
  ];
  const clusterdBin = clusterdCandidates.find((candidate) => fs.existsSync(candidate));
  const foundBin = resolveBinaryOnPath(['ggml-rpc-server', 'rpc-server']);

  const cacheStats = getTensorCacheStats();
  console.log(`[Cache] Persistent tensor cache: ${cacheStats.dir}`);
  console.log(`[Cache] Pre-cached shards: ${cacheStats.layerCount} (${cacheStats.totalMb} MB)`);

  if (clusterdBin && !foundBin) {
    console.log(`[*] Launching clusterd worker mode (${path.basename(clusterdBin)}) against ${master}...`);
    const workerArgs = ['worker', '--master', master, '--bind', bindHost, '--rpc-port', String(port)];
    const workerChild = spawn(clusterdBin, workerArgs, {
      cwd: cacheStats.dir,
      stdio: 'inherit',
      env: { ...process.env, CLUSTER_SECRET: secret },
    });
    workerChild.on('exit', (code) => process.exit(code ?? 0));
    process.on('SIGINT', () => {
      console.log('\n[*] Shutting down worker daemon...');
      workerChild.kill('SIGTERM');
    });
    return;
  }

  let rpcChild: ReturnType<typeof spawn> | null = null;
  if (clusterdBin) {
    console.log(`[*] Tip: prefer '${path.basename(clusterdBin)} worker --master ${master} --rpc-port ${port}' for integrated control-plane management.`);
  }
  if (foundBin) {
    console.warn(`[WARN] Raw ${path.basename(foundBin)} does NOT expose the v11 HMAC handshake listener; master v11 probes will reject it unless wrapped or paired with a v11 shim.`);
    console.log(`[*] Launching native ${path.basename(foundBin)} on ${bindHost}:${port} with -c cache...`);
    rpcChild = spawn(foundBin, ['-H', bindHost, '-p', String(port), '-t', '4', '-c'], {
      cwd: cacheStats.dir,
      stdio: 'inherit',
    });
  } else {
    console.log(`[!] Native ggml-rpc-server not found on PATH — running in standby registration mode.`);
  }

  const osType =
    process.platform === 'win32'
      ? 'windows'
      : process.platform === 'darwin'
        ? 'macos'
        : 'linux';

  // Register with Master (matches silica-core WorkerRegisterRequest camelCase DTO)
  const registerPayload = {
    id: `worker-${name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`,
    label: name,
    osType,
    ip: '127.0.0.1',
    rpcPort: port,
    protocolVersion: 11,
    linkType: 'Local',
    totalRamMb: Math.round(os.totalmem() / (1024 * 1024)),
    availableRamMb: Math.round(os.freemem() / (1024 * 1024)),
    vramTotalMb: 0,
    vramFreeMb: 0,
    computeTflops: 2.5,
    memBwGbps: 38,
    bigCores: Math.max(2, Math.floor(os.cpus().length / 2)),
    tempC: 35,
  };

  try {
    const regUrl = `${master.replace(/\/+$/, '')}/api/cluster/nodes/register`;
    const res = await fetch(regUrl, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', ...authHeaders() },
      body: JSON.stringify(registerPayload),
    });
    if (res.ok) {
      console.log(`[OK] Registered successfully with Master at ${master}`);
    } else {
      console.error(`[!] Registration failed: HTTP ${res.status} ${await res.text()}`);
    }
  } catch (err) {
    console.log(`[!] Note: Master at ${master} not yet reachable; worker listening on port ${port}.`);
  }

  process.on('SIGINT', () => {
    console.log('\n[*] Shutting down worker daemon...');
    rpcChild?.kill('SIGTERM');
    process.exit(0);
  });
}

async function handleStatus(args: string[]) {
  const flags = parseArgs(args);
  const master = String(flags.url || 'http://127.0.0.1:3000');

  try {
    const res = await fetch(`${master.replace(/\/+$/, '')}/api/cluster/state`, { headers: authHeaders() });
    if (!res.ok) {
      console.error(`Error: Master returned HTTP ${res.status}`);
      process.exit(1);
    }
    const data = (await res.json()) as {
      activeModel?: { name?: string } | null;
      engineStatus?: { running?: boolean } | null;
      plan?: {
        nodes?: Array<{
          label?: string;
          role?: string;
          allocatedLayers?: number;
          safeRamMb?: number;
          linkType?: string;
          rttMs?: number;
          tempC?: number;
          statusNote?: string;
        }>;
        estimatedClusterTokPerSec?: number;
      } | null;
    };
    const nodes = data.plan?.nodes ?? [];

    console.log('\n========================================================================');
    console.log(` SILICA CLUSTER STATUS`);
    console.log(` Model         : ${data.activeModel?.name ?? 'none'}`);
    console.log(` Engine State  : ${(data.engineStatus?.running ? 'running' : 'offline').toUpperCase()}`);
    console.log(` Active Workers: ${nodes.filter((n) => n.role === 'Worker').length}`);
    console.log(` Throughput Est: ${(data.plan?.estimatedClusterTokPerSec ?? 0).toFixed(1)} tok/s`);
    console.log('========================================================================\n');

    console.log(
      'Node'.padEnd(25) +
        'Role'.padEnd(10) +
        'Allocated'.padEnd(22) +
        'Safe Cap'.padEnd(14) +
        'Link'.padEnd(16) +
        'RTT'.padEnd(10) +
        'Temp'.padEnd(8) +
        'Status'
    );
    console.log('-'.repeat(110));

    for (const n of nodes) {
      console.log(
        String(n.label ?? '').slice(0, 23).padEnd(25) +
          String(n.role ?? '').padEnd(10) +
          String(n.allocatedLayers ?? 0).padEnd(22) +
          String(Math.round(n.safeRamMb ?? 0)).padEnd(14) +
          String(n.linkType ?? '').padEnd(16) +
          String(n.rttMs ?? 0).padEnd(10) +
          String(n.tempC ?? 0).padEnd(8) +
          String(n.statusNote ?? '')
      );
    }
    console.log('\n');
  } catch (err) {
    console.error(`Failed to connect to Master at ${master}: ${err instanceof Error ? err.message : err}`);
    process.exit(1);
  }
}

async function handleCache(args: string[]) {
  const sub = args[0] || 'stats';
  if (sub === 'stats') {
    const s = getTensorCacheStats();
    console.log('\n--- Silica Tensor Cache Statistics ---');
    console.log(`Directory       : ${s.dir}`);
    console.log(`Total Files     : ${s.totalFiles}`);
    console.log(`Cached Shards   : ${s.layerCount}`);
    console.log(`Storage Size    : ${s.totalMb} MB (${s.totalBytes.toLocaleString()} bytes)`);
    console.log(`Cache Hits      : ${s.hitCount}`);
    console.log(`Bandwidth Saved : ${s.bandwidthSavedMb} MB`);
    console.log(`Status          : ${s.statusLabel}\n`);
  } else if (sub === 'clear') {
    const c = clearTensorCache();
    console.log(`[Cache] Cleared ${c.deletedFiles} cached files (${(c.freedBytes / (1024 * 1024)).toFixed(2)} MB freed).`);
  } else if (sub === 'verify') {
    const model = args[1] || 'model';
    const start = Number(args[2] || 0);
    const end = Number(args[3] || 10);
    const v = checkLayerRangeCached(model, start, end);
    console.log(`\n--- Layer Cache Verification: ${model} [L${start}..L${end}] ---`);
    console.log(`All Cached      : ${v.allCached ? 'YES (0 MB transfer needed)' : 'NO'}`);
    console.log(`Hit Rate        : ${v.hitRatePct}% (${v.cachedLayers.length}/${v.totalLayers} layers)`);
    console.log(`Residency       : ${v.tensorResidency}`);
    console.log(`Est. Launch Time: ${v.estimatedLaunchTimeMs} ms\n`);
  } else {
    console.log('Usage: silica cache [stats | clear | verify <model> <start> <end>]');
  }
}

async function handleDoctor(args: string[]) {
  const flags = parseArgs(args);
  const master = String(flags.master || 'http://127.0.0.1:3000');
  const full = Boolean(flags.full);
  let failures = 0;
  let warnings = 0;
  let passes = 0;

  function check(name: string, ok: boolean, detail?: string) {
    if (ok) {
      passes++;
      console.log(`  [OK] ${name}`);
    } else {
      failures++;
      console.log(`  [FAIL] ${name}${detail ? ` - ${detail}` : ''}`);
    }
  }
  function warn(name: string, detail?: string) {
    warnings++;
    console.log(`  [WARN] ${name}${detail ? ` - ${detail}` : ''}`);
  }

  console.log('\n========================================================================');
  console.log(` SILICA DOCTOR - Cluster Health & Security Diagnostics`);
  console.log(` Master: ${master}`);
  console.log('========================================================================\n');

  // 1. clusterd binary check
  const binaryCandidates = [
    path.resolve(__dirname, '..', 'silica-core', 'target', 'release', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
    path.resolve(__dirname, '..', 'silica-core', 'target', 'debug', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
  ];
  const binaryPath = binaryCandidates.find((candidate) => fs.existsSync(candidate));
  check('clusterd binary present', !!binaryPath, binaryPath ? binaryPath : 'not found');

  // 2. Master reachability
  let masterReachable = false;
  let healthData: any = null;
  try {
    const res = await fetch(`${master.replace(/\/+$/, '')}/health`, { headers: authHeaders() });
    masterReachable = res.ok;
    if (res.ok) healthData = await res.json();
  } catch { /* master not reachable */ }
  check('Master reachable (HTTP 200 /health)', masterReachable);

  if (masterReachable) {
    check('Master version reported', !!healthData?.version, healthData?.version ?? 'missing');
    check('Master runtime is rust-clusterd', healthData?.runtime === 'rust-clusterd', healthData?.runtime ?? 'missing');
    check('RPC protocol v11 advertised', healthData?.rpcProtocolVersion === 11, String(healthData?.rpcProtocolVersion ?? 'missing'));
    check('Engine status reported', typeof healthData?.engineRunning === 'boolean', String(healthData?.engineRunning ?? 'missing'));
    check('Draining state reported', typeof healthData?.draining === 'boolean', String(healthData?.draining ?? 'missing'));
    check('Readiness state reported', typeof healthData?.ready === 'boolean', String(healthData?.ready ?? 'missing'));
    check('Verified workers count reported', typeof healthData?.verifiedWorkers === 'number', String(healthData?.verifiedWorkers ?? 'missing'));
    if (Array.isArray(healthData?.degradedReasons) && healthData.degradedReasons.length > 0) {
      warn('Master reports degraded reasons', healthData.degradedReasons.join(', '));
    }
  }

  // 3. Metrics endpoint
  let metricsReachable = false;
  try {
    const res = await fetch(`${master.replace(/\/+$/, '')}/metrics`, { headers: authHeaders() });
    metricsReachable = res.ok;
  } catch { /* metrics not reachable */ }
  check('/metrics endpoint available', metricsReachable);

  // 4. Auth configuration
  let masterHost = '';
  let masterPort = 3000;
  try {
    const parsedUrl = new URL(master);
    masterHost = parsedUrl.hostname.toLowerCase();
    masterPort = parsedUrl.port
      ? Number(parsedUrl.port)
      : parsedUrl.protocol === 'https:'
        ? 443
        : 80;
  } catch {
    warn('Master URL could not be parsed cleanly', master);
  }
  const bindIsLoopback =
    masterHost === '127.0.0.1' ||
    masterHost === 'localhost' ||
    masterHost === '::1' ||
    masterHost === '[::1]';
  const apiToken = process.env.CLUSTER_API_TOKEN?.trim();
  const clusterSecret = process.env.CLUSTER_SECRET?.trim();
  const isDefaultSecret = !clusterSecret || clusterSecret === 'clusterd-default-hmac-key';
  if (apiToken) {
    passes++;
    console.log('  [OK] CLUSTER_API_TOKEN set');
  } else if (bindIsLoopback) {
    console.log('  [INFO] CLUSTER_API_TOKEN not set (allowed for loopback dev)');
  } else {
    failures++;
    console.log('  [FAIL] CLUSTER_API_TOKEN required for non-loopback master');
  }
  if (isDefaultSecret) {
    warnings++;
    console.log('  [WARN] CLUSTER_SECRET is default or empty - non-loopback binds will be refused');
  } else {
    passes++;
    console.log('  [OK] CLUSTER_SECRET is configured (non-default)');
  }

  // 5. Auth enforcement (if master reachable)
  if (masterReachable && apiToken) {
    try {
      const res = await fetch(`${master.replace(/\/+$/, '')}/api/pairing/devices`, {
        headers: { Authorization: `Bearer ${apiToken}`, Accept: 'application/json' },
      });
      check('Admin token can list devices', res.ok, res.ok ? '' : `HTTP ${res.status}`);
    } catch {
      failures++;
      console.log('  [FAIL] Admin token device list request failed');
    }
  }

  // 6. Full checks: network & Android
  if (full) {
    console.log('\n--- Full diagnostics ---');

    // ADB availability
    const adbPath = resolveBinaryOnPath(['adb']);
    check('ADB available on PATH', !!adbPath, adbPath ? adbPath : 'not found');

    // Android devices
    if (adbPath) {
      try {
        const { execFileSync } = await import('child_process');
        const out = execFileSync(adbPath, ['devices'], { encoding: 'utf8', timeout: 5000 });
        const lines = out.trim().split('\n').slice(1);
        const devices = lines.filter((l: string) => l.trim().endsWith('device')).map((l: string) => l.split(/\s+/)[0]);
        check(`Android devices found (${devices.length})`, devices.length > 0, devices.length ? devices.join(', ') : 'none');
        if (devices.length > 0) {
          console.log(`  [INFO] Use -PsilicaRequireWorkerControlAuth=false only as one-release escape hatch`);
        }
      } catch {
        warn('ADB device enumeration failed');
      }
    }

    // Port checks (respect parsed --master host/port for master port; worker tunnels are loopback)
    const net = await import('net');
    const targetHost = masterHost ? masterHost.replace(/^\[|\]$/g, '') : '127.0.0.1';
    const portChecks: Array<{ host: string; port: number }> = [
      { host: targetHost, port: masterPort },
      { host: '127.0.0.1', port: 50055 },
      { host: '127.0.0.1', port: 51055 },
      { host: '127.0.0.1', port: 52055 },
    ];
    for (const target of portChecks) {
      const s = new net.Socket();
      const result = await new Promise<boolean>((resolve) => {
        s.setTimeout(1000);
        s.once('connect', () => { s.destroy(); resolve(true); });
        s.once('error', () => resolve(false));
        s.once('timeout', () => { s.destroy(); resolve(false); });
        s.connect(target.port, target.host);
      });
      check(`Port ${target.port} listening on ${target.host}`, result);
    }
  }

  console.log('\n========================================================================');
  console.log(` SUMMARY: ${passes} passed, ${warnings} warned, ${failures} failed`);
  console.log('========================================================================\n');

  process.exit(failures > 0 ? 1 : 0);
}

async function main() {
  const [cmd, ...rest] = process.argv.slice(2);

  switch (cmd) {
    case 'serve':
      await handleServe(rest);
      break;
    case 'run':
      await handleRun(rest);
      break;
    case 'status':
      await handleStatus(rest);
      break;
    case 'cache':
      await handleCache(rest);
      break;
    case 'doctor':
      await handleDoctor(rest);
      break;
    case 'test': {
      const child = spawn('npm', ['test'], { stdio: 'inherit', shell: true });
      child.on('exit', (c) => process.exit(c ?? 0));
      break;
    }
    default:
      console.log(USAGE);
      break;
  }
}

main().catch((err) => {
  console.error('Fatal CLI Error:', err);
  process.exit(1);
});
