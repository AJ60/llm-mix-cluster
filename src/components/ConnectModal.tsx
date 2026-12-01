import React, { useEffect, useState } from 'react';
import { KeyRound, X } from 'lucide-react';
import {
  API_AUTH_CHANGED_EVENT,
  API_UNAUTHORIZED_EVENT,
  getApiToken,
  setApiToken,
} from '../service/apiAuth';

export const ConnectModal: React.FC = () => {
  const [open, setOpen] = useState(false);
  const [token, setToken] = useState('');

  useEffect(() => {
    const onUnauthorized = () => {
      setToken(getApiToken());
      setOpen(true);
    };
    window.addEventListener(API_UNAUTHORIZED_EVENT, onUnauthorized);
    return () => window.removeEventListener(API_UNAUTHORIZED_EVENT, onUnauthorized);
  }, []);

  if (!open) return null;

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    setApiToken(token);
    setOpen(false);
    window.dispatchEvent(new Event(API_AUTH_CHANGED_EVENT));
  };

  return (
    <div
      className="fixed inset-0 z-[60] flex items-center justify-center bg-slate-950/60 p-4 backdrop-blur-sm"
      role="dialog"
      aria-modal="true"
      aria-label="Connect to cluster"
    >
      <form
        onSubmit={submit}
        className="w-full max-w-sm rounded-xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-[#111827] p-5 space-y-4 shadow-2xl"
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
            <KeyRound className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />
            Connect to cluster
          </div>
          <button
            type="button"
            aria-label="Close"
            onClick={() => setOpen(false)}
            className="p-1 rounded-lg text-slate-500 hover:bg-slate-100 dark:hover:bg-slate-800"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
        <p className="text-xs text-slate-600 dark:text-slate-400">
          This coordinator requires a bearer token. Enter <code>CLUSTER_API_TOKEN</code> from the master.
        </p>
        <input
          type="password"
          value={token}
          onChange={(event) => setToken(event.target.value)}
          placeholder="Bearer token"
          autoFocus
          className="w-full rounded-lg border border-slate-200 dark:border-slate-700 bg-slate-50 dark:bg-[#0D1424] px-3 py-2 text-xs font-mono text-slate-900 dark:text-slate-100"
        />
        <button
          type="submit"
          disabled={!token.trim()}
          className="w-full py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-medium"
        >
          Save token and reconnect
        </button>
      </form>
    </div>
  );
};
