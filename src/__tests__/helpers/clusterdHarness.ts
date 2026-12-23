import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, '..', '..', '..');

export interface ClusterdHarness {
  baseUrl: string;
  cwd: string;
  stop: () => Promise<void>;
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (!address || typeof address === 'string') {
        server.close();
        reject(new Error('no ephemeral port'));
        return;
      }
      server.close(() => resolve(address.port));
    });
  });
}

export interface StartClusterdOptions {
  cwd?: string;
  keepCwd?: boolean;
}

export interface RustSourceStamp {
  path: string;
  mtimeMs: number;
}

export function findNewestRustSource(silicaCoreDir: string): RustSourceStamp | null {
  let newest: RustSourceStamp | null = null;
  const checkFile = (filePath: string) => {
    try {
      const stat = fs.statSync(filePath);
      if (!newest || stat.mtimeMs > newest.mtimeMs) {
        newest = { path: filePath, mtimeMs: stat.mtimeMs };
      }
    } catch {
      // ignore missing optional files
    }
  };

  checkFile(path.join(silicaCoreDir, 'Cargo.toml'));

  const walk = (dir: string) => {
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const fullPath = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(fullPath);
      } else if (entry.isFile() && entry.name.endsWith('.rs')) {
        checkFile(fullPath);
      }
    }
  };

  walk(path.join(silicaCoreDir, 'src'));
  return newest;
}

export interface ResolveClusterdBinaryOptions {
  platform?: NodeJS.Platform;
  allowStale?: boolean;
}

export function resolveClusterdBinary(
  workspaceRoot: string,
  opts: ResolveClusterdBinaryOptions = {},
): string | undefined {
  const exeName = (opts.platform ?? process.platform) === 'win32' ? 'clusterd.exe' : 'clusterd';
  const candidates = [
    path.join(workspaceRoot, 'silica-core', 'target', 'release', exeName),
    path.join(workspaceRoot, 'silica-core', 'target', 'debug', exeName),
  ];

  const existing = candidates
    .filter((candidate) => fs.existsSync(candidate))
    .map((candidate) => ({ candidate, mtimeMs: fs.statSync(candidate).mtimeMs }))
    .sort((a, b) => b.mtimeMs - a.mtimeMs);

  const selected = existing[0];
  if (!selected) {
    return undefined;
  }

  const allowStale = opts.allowStale ?? process.env.SILICA_ALLOW_STALE_CLUSTERD === '1';
  if (!allowStale) {
    const newestSource = findNewestRustSource(path.join(workspaceRoot, 'silica-core'));
    if (newestSource && selected.mtimeMs + 1000 < newestSource.mtimeMs) {
      const relBin = path.relative(workspaceRoot, selected.candidate);
      const relSrc = path.relative(workspaceRoot, newestSource.path);
      throw new Error(
        `Stale clusterd binary (${relBin} is older than ${relSrc}). Rebuild with \`cargo build --manifest-path silica-core/Cargo.toml\` (or \`--release\`), or set SILICA_ALLOW_STALE_CLUSTERD=1 to bypass.`,
      );
    }
  }

  return selected.candidate;
}

export async function startClusterd(
  extraEnv: Record<string, string> = {},
  opts: StartClusterdOptions = {},
): Promise<ClusterdHarness> {
  const binary = resolveClusterdBinary(root);
  if (!binary) {
    throw new Error('clusterd not built; run `cd silica-core && cargo build`');
  }
  const port = await freePort();
  const cwd = opts.cwd ?? fs.mkdtempSync(path.join(os.tmpdir(), 'silica-clusterd-test-'));
  fs.mkdirSync(cwd, { recursive: true });
  const keepCwd = opts.keepCwd ?? Boolean(opts.cwd);
  const spawnCmd = binary;
  const spawnArgs = ['--port', String(port), '--bind', '127.0.0.1'];
  // Inherit the process environment but deliberately strip any ambient
  // CLUSTER_API_TOKEN so auth enforcement is opt-in per test via extraEnv;
  // a developer's shell token must not silently disable auth in the harness.
  const env: Record<string, string | undefined> = { ...process.env };
  delete env.CLUSTER_API_TOKEN;
  env.NODE_ENV = 'production';
  env.SILICA_RUNTIME_LABEL = 'rust-clusterd';
  env.CLUSTER_SECRET = 'clusterd-default-hmac-key';
  env.SILICA_TENSOR_CACHE_DIR = path.join(cwd, 'cache');
  env.SILICA_SETTINGS_PATH = path.join(cwd, 'settings.json');
  env.SILICA_DEVICES_PATH = path.join(cwd, 'devices.json');
  env.SILICA_DISABLE_ADB_AUTO_CONNECT = '1';
  Object.assign(env, extraEnv);
  const child: ChildProcess = spawn(spawnCmd, spawnArgs, {
    cwd,
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  const baseUrl = `http://127.0.0.1:${port}`;
  // Bounded, deterministic readiness polling: no wall-clock deadline drives
  // success; each attempt is an explicit, countable step.
  const maxReadyAttempts = 150;
  for (let readyAttempt = 0; readyAttempt < maxReadyAttempts; readyAttempt += 1) {
    if (child.exitCode !== null) {
      throw new Error(`clusterd exited (${child.exitCode}): ${stderr.slice(-2000)}`);
    }
    try {
      const res = await fetch(`${baseUrl}/health`);
      if (res.ok) {
        return {
          baseUrl,
          cwd,
          stop: async () => {
            child.kill('SIGTERM');
            await new Promise<void>((resolve) => {
              if (child.exitCode !== null) return resolve();
              child.once('exit', () => resolve());
              setTimeout(() => {
                child.kill('SIGKILL');
                resolve();
              }, 3000);
            });
            child.stdout?.destroy();
            child.stderr?.destroy();
            if (keepCwd) return;
            for (let attempt = 0; attempt < 10; attempt += 1) {
              try {
                fs.rmSync(cwd, { recursive: true, force: true });
                return;
              } catch {
                await new Promise((resolve) => setTimeout(resolve, 100));
              }
            }
          },
        };
      }
    } catch {
      // not ready
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  child.kill('SIGKILL');
  throw new Error(`clusterd did not become ready: ${stderr.slice(-2000)}`);
}
