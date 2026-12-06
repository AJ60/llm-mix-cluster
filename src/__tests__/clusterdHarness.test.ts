import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { resolveClusterdBinary } from './helpers/clusterdHarness';

function makeWorkspace() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'silica-harness-test-'));
  fs.mkdirSync(path.join(dir, 'silica-core', 'src'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'silica-core', 'Cargo.toml'), '[package]\nname = "silica-core"\n');
  fs.writeFileSync(path.join(dir, 'silica-core', 'src', 'engine.rs'), '// engine\n');
  return dir;
}

function setMtime(filePath: string, ms: number) {
  const sec = ms / 1000;
  fs.utimesSync(filePath, sec, sec);
}

test('resolveClusterdBinary returns undefined when no binary exists', () => {
  const dir = makeWorkspace();
  try {
    assert.equal(resolveClusterdBinary(dir, { platform: 'linux' }), undefined);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('resolveClusterdBinary throws when binary is older than Rust source', () => {
  const dir = makeWorkspace();
  try {
    const releaseBin = path.join(dir, 'silica-core', 'target', 'release', 'clusterd');
    fs.mkdirSync(path.dirname(releaseBin), { recursive: true });
    fs.writeFileSync(releaseBin, 'old-bin');
    const now = Date.now();
    setMtime(releaseBin, now - 20_000);
    setMtime(path.join(dir, 'silica-core', 'src', 'engine.rs'), now);

    assert.throws(
      () => resolveClusterdBinary(dir, { platform: 'linux', allowStale: false }),
      /Stale clusterd binary/,
    );
    assert.equal(
      resolveClusterdBinary(dir, { platform: 'linux', allowStale: true }),
      releaseBin,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('resolveClusterdBinary prefers the newer debug binary over a stale release binary', () => {
  const dir = makeWorkspace();
  try {
    const releaseBin = path.join(dir, 'silica-core', 'target', 'release', 'clusterd.exe');
    const debugBin = path.join(dir, 'silica-core', 'target', 'debug', 'clusterd.exe');
    fs.mkdirSync(path.dirname(releaseBin), { recursive: true });
    fs.mkdirSync(path.dirname(debugBin), { recursive: true });
    fs.writeFileSync(releaseBin, 'stale-release');
    fs.writeFileSync(debugBin, 'fresh-debug');

    const now = Date.now();
    setMtime(path.join(dir, 'silica-core', 'Cargo.toml'), now - 10_000);
    setMtime(path.join(dir, 'silica-core', 'src', 'engine.rs'), now - 10_000);
    setMtime(releaseBin, now - 20_000);
    setMtime(debugBin, now);

    assert.equal(
      resolveClusterdBinary(dir, { platform: 'win32', allowStale: false }),
      debugBin,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
