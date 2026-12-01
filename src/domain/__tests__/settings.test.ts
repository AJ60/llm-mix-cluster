import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_SETTINGS,
  LEGACY_THEME_STORAGE_KEY,
  SETTINGS_STORAGE_KEY,
  dismissMigrationBanner,
  loadSettings,
  resolveDarkTheme,
  saveSettings,
  shouldShowMigrationBanner,
} from '../settings';

class MemoryStorage {
  private map = new Map<string, string>();
  getItem(key: string): string | null {
    return this.map.has(key) ? (this.map.get(key) as string) : null;
  }
  setItem(key: string, value: string): void {
    this.map.set(key, String(value));
  }
  removeItem(key: string): void {
    this.map.delete(key);
  }
  clear(): void {
    this.map.clear();
  }
}

function withStorage(store: MemoryStorage, fn: () => void): void {
  const g = globalThis as unknown as { window?: { localStorage: Storage } };
  const prev = g.window;
  g.window = { localStorage: store as unknown as Storage };
  try {
    fn();
  } finally {
    if (prev === undefined) delete g.window;
    else g.window = prev;
  }
}

test('loadSettings returns defaults when storage empty', () => {
  withStorage(new MemoryStorage(), () => {
    const { settings, migrated } = loadSettings();
    assert.equal(migrated, false);
    assert.deepEqual(settings, DEFAULT_SETTINGS);
  });
});

test('loadSettings migrates legacy theme key and writes unified settings', () => {
  const store = new MemoryStorage();
  store.setItem(LEGACY_THEME_STORAGE_KEY, 'light');
  withStorage(store, () => {
    const { settings, migrated } = loadSettings();
    assert.equal(migrated, true);
    assert.equal(settings.themeMode, 'light');
    assert.ok(store.getItem(SETTINGS_STORAGE_KEY) !== null);
    assert.equal(shouldShowMigrationBanner(), true);
    dismissMigrationBanner();
    assert.equal(shouldShowMigrationBanner(), false);
  });
});

test('loadSettings prefers unified key over legacy key', () => {
  const store = new MemoryStorage();
  store.setItem(LEGACY_THEME_STORAGE_KEY, 'dark');
  store.setItem(SETTINGS_STORAGE_KEY, JSON.stringify({ ...DEFAULT_SETTINGS, themeMode: 'light', updateChannel: 'beta' }));
  withStorage(store, () => {
    const { settings, migrated } = loadSettings();
    assert.equal(migrated, false);
    assert.equal(settings.themeMode, 'light');
    assert.equal(settings.updateChannel, 'beta');
  });
});

test('loadSettings sanitizes corrupt and out-of-range values', () => {
  const store = new MemoryStorage();
  store.setItem(SETTINGS_STORAGE_KEY, JSON.stringify({
    themeMode: 'neon',
    updateChannel: 'canary',
    engine: { defaultContextSize: 1e12, defaultGpuAssist: 'yes' },
    sessions: { maxSessions: -5, maxMessagesPerSession: 99999999 },
  }));
  withStorage(store, () => {
    const { settings } = loadSettings();
    assert.equal(settings.themeMode, DEFAULT_SETTINGS.themeMode);
    assert.equal(settings.updateChannel, 'stable');
    assert.equal(settings.engine.defaultContextSize, 131072);
    assert.equal(settings.engine.defaultGpuAssist, false);
    assert.equal(settings.sessions.maxSessions, 1);
    assert.equal(settings.sessions.maxMessagesPerSession, 5000);
  });
});

test('loadSettings survives invalid JSON', () => {
  const store = new MemoryStorage();
  store.setItem(SETTINGS_STORAGE_KEY, '{not json');
  withStorage(store, () => {
    const { settings } = loadSettings();
    assert.deepEqual(settings, DEFAULT_SETTINGS);
  });
});

test('saveSettings round-trips through loadSettings', () => {
  const store = new MemoryStorage();
  withStorage(store, () => {
    const next = { ...DEFAULT_SETTINGS, updateChannel: 'nightly' as const, engine: { ...DEFAULT_SETTINGS.engine, defaultGpuAssist: true } };
    saveSettings(next);
    const { settings } = loadSettings();
    assert.equal(settings.updateChannel, 'nightly');
    assert.equal(settings.engine.defaultGpuAssist, true);
  });
});

test('resolveDarkTheme maps modes deterministically', () => {
  assert.equal(resolveDarkTheme('dark'), true);
  assert.equal(resolveDarkTheme('light'), false);
});
