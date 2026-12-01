import React, { useState } from 'react';
import {
  ChevronDown,
  Cpu,
  MessageSquare,
  Palette,
  RefreshCw,
  Settings as SettingsIcon,
  ShieldAlert,
} from 'lucide-react';
import {
  SilicaSettings,
  ThemeMode,
  UpdateChannel,
} from '../domain/settings';

export interface SettingsPageProps {
  settings: SilicaSettings;
  onChange: (next: SilicaSettings) => void;
  serverVersion?: { version: string; buildSha: string } | null;
}

const inputClass =
  'w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-white dark:bg-[#111827] px-3 py-2 text-sm text-slate-900 dark:text-slate-100';
const labelClass = 'text-sm font-medium text-slate-700 dark:text-slate-300';
const hintClass = 'text-[11px] text-slate-500 dark:text-slate-400';

function Section({
  icon,
  title,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  children: React.ReactNode;
}) {
  return (
    <section className="rounded-xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-[#111827] p-5 space-y-4">
      <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100 flex items-center gap-1.5">
        {icon}
        {title}
      </h2>
      {children}
    </section>
  );
}

export const SettingsPage: React.FC<SettingsPageProps> = ({ settings, onChange, serverVersion }) => {
  const [showAdvanced, setShowAdvanced] = useState(false);
  const update = (mutate: (s: SilicaSettings) => SilicaSettings) => onChange(mutate(settings));

  return (
    <div className="space-y-4 max-w-3xl">
      <div className="flex items-center gap-2">
        <SettingsIcon className="w-5 h-5 text-emerald-600 dark:text-emerald-400" />
        <div>
          <h1 className="text-lg font-semibold text-[var(--text-primary)]">Settings</h1>
          <p className="text-xs text-[var(--text-muted)]">
            Stored locally and engine defaults synced to coordinator (/api/settings).
          </p>
        </div>
      </div>

      <Section icon={<Palette className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />} title="General">
        <div className="space-y-1.5">
          <label className={labelClass} htmlFor="settings-theme">Theme</label>
          <select
            id="settings-theme"
            className={inputClass}
            value={settings.themeMode}
            onChange={(e) => update((s) => ({ ...s, themeMode: e.target.value as ThemeMode }))}
          >
            <option value="system">System</option>
            <option value="light">Light</option>
            <option value="dark">Dark</option>
          </select>
        </div>
        <div className="space-y-1.5">
          <label className={labelClass} htmlFor="settings-channel">Update channel</label>
          <select
            id="settings-channel"
            className={inputClass}
            value={settings.updateChannel}
            onChange={(e) => update((s) => ({ ...s, updateChannel: e.target.value as UpdateChannel }))}
          >
            <option value="stable">stable</option>
            <option value="beta">beta</option>
            <option value="nightly">nightly</option>
          </select>
          <p className={hintClass}>Used by the desktop app updater. Current build: {serverVersion?.version ?? 'dev'} · {serverVersion?.buildSha ?? 'local'}</p>
        </div>
      </Section>

      <Section icon={<Cpu className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />} title="Engine defaults">
        <label className="flex items-center gap-2 text-sm text-slate-700 dark:text-slate-300">
          <input
            type="checkbox"
            checked={settings.engine.defaultGpuAssist}
            onChange={(e) => update((s) => ({ ...s, engine: { ...s.engine, defaultGpuAssist: e.target.checked } }))}
          />
          GPU assist for low-VRAM large MoE models (partial -ngl instead of -dev none)
        </label>
        <div className="space-y-1.5">
          <label className={labelClass} htmlFor="settings-ctx">Default context size</label>
          <input
            id="settings-ctx"
            type="number"
            min={512}
            max={131072}
            step={512}
            className={inputClass}
            value={settings.engine.defaultContextSize}
            onChange={(e) => {
              const n = Number(e.target.value);
              if (Number.isFinite(n)) update((s) => ({ ...s, engine: { ...s.engine, defaultContextSize: n } }));
            }}
          />
        </div>
        <label className="flex items-center gap-2 text-sm text-slate-700 dark:text-slate-300">
          <input
            type="checkbox"
            checked={settings.engine.agentToolsEnabled}
            onChange={(e) => update((s) => ({ ...s, engine: { ...s.engine, agentToolsEnabled: e.target.checked } }))}
          />
          Enable agent tools by default in new chats
        </label>
      </Section>

      <Section icon={<MessageSquare className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />} title="Sessions">
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div className="space-y-1.5">
            <label className={labelClass} htmlFor="settings-maxsessions">Max sessions per model</label>
            <input
              id="settings-maxsessions"
              type="number"
              min={1}
              max={1000}
              className={inputClass}
              value={settings.sessions.maxSessions}
              onChange={(e) => {
                const n = Number(e.target.value);
                if (Number.isFinite(n)) update((s) => ({ ...s, sessions: { ...s.sessions, maxSessions: n } }));
              }}
            />
          </div>
          <div className="space-y-1.5">
            <label className={labelClass} htmlFor="settings-maxmsgs">Max messages per session</label>
            <input
              id="settings-maxmsgs"
              type="number"
              min={10}
              max={5000}
              className={inputClass}
              value={settings.sessions.maxMessagesPerSession}
              onChange={(e) => {
                const n = Number(e.target.value);
                if (Number.isFinite(n)) update((s) => ({ ...s, sessions: { ...s.sessions, maxMessagesPerSession: n } }));
              }}
            />
          </div>
        </div>
        <label className="flex items-center gap-2 text-sm text-slate-700 dark:text-slate-300">
          <input
            type="checkbox"
            checked={settings.sessions.openLastSessionOnModelSwitch}
            onChange={(e) => update((s) => ({ ...s, sessions: { ...s.sessions, openLastSessionOnModelSwitch: e.target.checked } }))}
          />
          Open the last session when switching models
        </label>
      </Section>

      <button
        type="button"
        onClick={() => setShowAdvanced((v) => !v)}
        className="inline-flex items-center gap-1.5 text-xs font-medium text-slate-600 dark:text-slate-400 hover:text-slate-900 dark:hover:text-slate-200"
        aria-expanded={showAdvanced}
      >
        <ChevronDown className={`w-3.5 h-3.5 transition-transform ${showAdvanced ? 'rotate-180' : ''}`} />
        Advanced
      </button>

      {showAdvanced && (
        <section className="rounded-xl border border-amber-500/40 bg-amber-500/10 p-5 space-y-3">
          <h2 className="text-sm font-semibold text-amber-800 dark:text-amber-300 flex items-center gap-1.5">
            <ShieldAlert className="w-4 h-4" />
            Security notes
          </h2>
          <ul className="text-[11px] text-amber-900 dark:text-amber-200/90 space-y-1 list-disc list-inside">
            <li>The coordinator binds to 127.0.0.1 by default; LAN exposure requires <code className="font-mono">CLUSTER_API_TOKEN</code> and a Bearer token.</li>
            <li>Browser WebGPU workers are disabled; registration requires <code className="font-mono">CLUSTER_ALLOW_BROWSER_WORKERS=1</code>.</li>
            <li>The pairing QR never contains the cluster secret; the secret is never broadcast.</li>
          </ul>
          <p className={hintClass}>
            <RefreshCw className="w-3 h-3 inline mr-1" />
            Update channel selection here is local-only until the desktop updater ships in the release pipeline.
          </p>
        </section>
      )}
    </div>
  );
};
