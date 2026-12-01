export type ThemeMode = 'system' | 'light' | 'dark';
export type UpdateChannel = 'stable' | 'beta' | 'nightly';

export interface SilicaSettings {
  version: 1;
  themeMode: ThemeMode;
  updateChannel: UpdateChannel;
  engine: {
    defaultGpuAssist: boolean;
    defaultContextSize: number;
    agentToolsEnabled: boolean;
  };
  sessions: {
    maxSessions: number;
    maxMessagesPerSession: number;
    openLastSessionOnModelSwitch: boolean;
  };
}

export const SETTINGS_STORAGE_KEY = 'silica.settings.v1';
export const LEGACY_THEME_STORAGE_KEY = 'silica.theme.v1';
export const SETTINGS_MIGRATED_BANNER_KEY = 'silica.settings.migratedBannerDismissed.v1';

export const DEFAULT_SETTINGS: SilicaSettings = {
  version: 1,
  themeMode: 'system',
  updateChannel: 'stable',
  engine: {
    defaultGpuAssist: false,
    defaultContextSize: 4096,
    agentToolsEnabled: false,
  },
  sessions: {
    maxSessions: 200,
    maxMessagesPerSession: 500,
    openLastSessionOnModelSwitch: true,
  },
};

function isThemeMode(value: unknown): value is ThemeMode {
  return value === 'system' || value === 'light' || value === 'dark';
}

function isUpdateChannel(value: unknown): value is UpdateChannel {
  return value === 'stable' || value === 'beta' || value === 'nightly';
}

function clampInt(value: unknown, min: number, max: number, fallback: number): number {
  const n = typeof value === 'number' && Number.isFinite(value) ? Math.trunc(value) : NaN;
  if (Number.isNaN(n)) return fallback;
  return Math.min(max, Math.max(min, n));
}

function sanitize(raw: unknown): SilicaSettings {
  const base = DEFAULT_SETTINGS;
  if (typeof raw !== 'object' || raw === null) return { ...base };
  const r = raw as Record<string, unknown>;
  const engine = (typeof r.engine === 'object' && r.engine !== null ? r.engine : {}) as Record<string, unknown>;
  const sessions = (typeof r.sessions === 'object' && r.sessions !== null ? r.sessions : {}) as Record<string, unknown>;
  return {
    version: 1,
    themeMode: isThemeMode(r.themeMode) ? r.themeMode : base.themeMode,
    updateChannel: isUpdateChannel(r.updateChannel) ? r.updateChannel : base.updateChannel,
    engine: {
      defaultGpuAssist: typeof engine.defaultGpuAssist === 'boolean' ? engine.defaultGpuAssist : base.engine.defaultGpuAssist,
      defaultContextSize: clampInt(engine.defaultContextSize, 512, 131072, base.engine.defaultContextSize),
      agentToolsEnabled: typeof engine.agentToolsEnabled === 'boolean' ? engine.agentToolsEnabled : base.engine.agentToolsEnabled,
    },
    sessions: {
      maxSessions: clampInt(sessions.maxSessions, 1, 1000, base.sessions.maxSessions),
      maxMessagesPerSession: clampInt(sessions.maxMessagesPerSession, 10, 5000, base.sessions.maxMessagesPerSession),
      openLastSessionOnModelSwitch:
        typeof sessions.openLastSessionOnModelSwitch === 'boolean'
          ? sessions.openLastSessionOnModelSwitch
          : base.sessions.openLastSessionOnModelSwitch,
    },
  };
}

function storage(): Storage | null {
  try {
    if (typeof window !== 'undefined' && window.localStorage) return window.localStorage;
  } catch {
    // ignore
  }
  return null;
}

export interface LoadSettingsResult {
  settings: SilicaSettings;
  migrated: boolean;
}

export function loadSettings(): LoadSettingsResult {
  const store = storage();
  if (!store) return { settings: { ...DEFAULT_SETTINGS }, migrated: false };
  let migrated = false;
  try {
    const raw = store.getItem(SETTINGS_STORAGE_KEY);
    if (raw) {
      return { settings: sanitize(JSON.parse(raw)), migrated: false };
    }
    // Migrate legacy theme-only key into the unified settings object.
    const legacyTheme = store.getItem(LEGACY_THEME_STORAGE_KEY);
    const settings = { ...DEFAULT_SETTINGS };
    if (legacyTheme && isThemeMode(legacyTheme)) {
      settings.themeMode = legacyTheme;
      migrated = true;
    }
    store.setItem(SETTINGS_STORAGE_KEY, JSON.stringify(settings));
    if (migrated) store.setItem(SETTINGS_MIGRATED_BANNER_KEY, '1');
    return { settings, migrated };
  } catch {
    return { settings: { ...DEFAULT_SETTINGS }, migrated: false };
  }
}

export function saveSettings(settings: SilicaSettings): void {
  const store = storage();
  if (!store) return;
  try {
    store.setItem(SETTINGS_STORAGE_KEY, JSON.stringify(settings));
  } catch {
    // ignore quota errors
  }
}

export function shouldShowMigrationBanner(): boolean {
  const store = storage();
  if (!store) return false;
  try {
    return store.getItem(SETTINGS_MIGRATED_BANNER_KEY) === '1' && store.getItem(SETTINGS_STORAGE_KEY) !== null;
  } catch {
    return false;
  }
}

export function dismissMigrationBanner(): void {
  const store = storage();
  if (!store) return;
  try {
    store.removeItem(SETTINGS_MIGRATED_BANNER_KEY);
  } catch {
    // ignore
  }
}

export function resolveDarkTheme(mode: ThemeMode): boolean {
  if (mode === 'dark') return true;
  if (mode === 'light') return false;
  if (typeof window === 'undefined' || !window.matchMedia) return true;
  return window.matchMedia('(prefers-color-scheme: dark)').matches;
}
