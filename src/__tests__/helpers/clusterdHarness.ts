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

export async function startClusterd(
  extraEnv: Record<string, string> = {},
  opts: StartClusterdOptions = {},
): Promise<ClusterdHarness> {
  const candidates = [
    path.join(root, 'silica-core', 'target', 'release', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
    path.join(root, 'silica-core', 'target', 'debug', process.platform === 'win32' ? 'clusterd.exe' : 'clusterd'),
  ];
  const binary = candidates.find((candidate) => fs.existsSync(candidate));
  const tsxCli = path.join(root, 'node_modules', 'tsx', 'dist', 'cli.mjs');
  const serverEntry = path.join(root, 'server.ts');
  if (!binary && (!fs.existsSync(tsxCli) || !fs.existsSync(serverEntry))) {
    throw new Error('clusterd not built; run `cd silica-core && cargo build`');
  }
  const port = await freePort();
  const cwd = opts.cwd ?? fs.mkdtempSync(path.join(os.tmpdir(), 'silica-clusterd-test-'));
  fs.mkdirSync(cwd, { recursive: true });
  const keepCwd = opts.keepCwd ?? Boolean(opts.cwd);
  const spawnCmd = binary ?? process.execPath;
  const spawnArgs = binary
    ? ['--port', String(port), '--bind', '127.0.0.1']
    : [tsxCli, serverEntry, '--port', String(port), '--bind', '127.0.0.1'];
  const child: ChildProcess = spawn(spawnCmd, spawnArgs, {
    cwd,
    env: {
      ...process.env,
      NODE_ENV: 'production',
      SILICA_RUNTIME_LABEL: 'rust-clusterd',
      CLUSTER_SECRET: 'clusterd-default-hmac-key',
      SILICA_TENSOR_CACHE_DIR: path.join(cwd, 'cache'),
      SILICA_DISABLE_ADB_AUTO_CONNECT: '1',
      ...extraEnv,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  const baseUrl = `http://127.0.0.1:${port}`;
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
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
