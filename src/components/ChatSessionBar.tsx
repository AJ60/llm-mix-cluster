import React, { useState } from 'react';
import { Check, MessageSquarePlus, Pencil, Trash2, X } from 'lucide-react';
import { ChatSessionSummary } from '../service/chatSessions';

interface ChatSessionBarProps {
  sessions: ChatSessionSummary[];
  activeSessionId: string | null;
  onSelectSession?: (id: string) => void;
  onNewSession?: () => void;
  onRenameSession?: (id: string, title: string) => void;
  onDeleteSession?: (id: string) => void;
}

export const ChatSessionBar: React.FC<ChatSessionBarProps> = ({
  sessions,
  activeSessionId,
  onSelectSession,
  onNewSession,
  onRenameSession,
  onDeleteSession,
}) => {
  const activeTitle = sessions.find((session) => session.id === activeSessionId)?.title ?? '';
  const [renaming, setRenaming] = useState(false);
  const [draftTitle, setDraftTitle] = useState('');
  const [confirmingDelete, setConfirmingDelete] = useState(false);

  const btnClass =
    'p-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] text-[var(--text-muted)] hover:text-[var(--text-primary)] hover:bg-[var(--surface-2)] transition-colors disabled:opacity-40';

  if (renaming && activeSessionId) {
    return (
      <form
        className="flex items-center gap-1.5 text-[11px]"
        onSubmit={(e) => {
          e.preventDefault();
          if (draftTitle.trim()) onRenameSession?.(activeSessionId, draftTitle.trim());
          setRenaming(false);
        }}
      >
        <input
          type="text"
          value={draftTitle}
          onChange={(e) => setDraftTitle(e.target.value)}
          placeholder="Session name"
          autoFocus
          className="w-44 rounded-lg border border-emerald-500/50 bg-[var(--surface-1)] px-2.5 py-1 text-xs text-[var(--text-primary)] focus:outline-hidden"
        />
        <button type="submit" aria-label="Save name" className={btnClass}>
          <Check className="w-3.5 h-3.5 text-emerald-500" />
        </button>
        <button type="button" aria-label="Cancel rename" onClick={() => setRenaming(false)} className={btnClass}>
          <X className="w-3.5 h-3.5" />
        </button>
      </form>
    );
  }

  return (
    <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
      <select
        aria-label="Select chat session"
        value={activeSessionId ?? ''}
        onChange={(event) => {
          setConfirmingDelete(false);
          onSelectSession?.(event.target.value);
        }}
        className="max-w-[220px] rounded-lg border border-[var(--border-subtle)] bg-[var(--surface-1)] px-2.5 py-1 text-xs text-[var(--text-primary)] focus:outline-hidden focus:border-emerald-500"
      >
        {sessions.length === 0 && <option value="">No sessions</option>}
        {sessions.map((session) => (
          <option key={session.id} value={session.id}>
            {session.title || 'New chat'} · {session.messageCount}
          </option>
        ))}
      </select>
      <button
        type="button"
        aria-label="New chat"
        title="New chat"
        onClick={() => {
          setConfirmingDelete(false);
          onNewSession?.();
        }}
        className={btnClass}
      >
        <MessageSquarePlus className="w-3.5 h-3.5" />
      </button>
      <button
        type="button"
        aria-label="Rename chat"
        title="Rename chat"
        disabled={!activeSessionId}
        onClick={() => {
          setConfirmingDelete(false);
          setDraftTitle(activeTitle);
          setRenaming(true);
        }}
        className={btnClass}
      >
        <Pencil className="w-3.5 h-3.5" />
      </button>
      {confirmingDelete && activeSessionId ? (
        <div className="inline-flex items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2 py-0.5 text-[11px] text-rose-600 dark:text-rose-400">
          <span>Delete?</span>
          <button
            type="button"
            aria-label="Confirm delete chat"
            onClick={() => {
              onDeleteSession?.(activeSessionId);
              setConfirmingDelete(false);
            }}
            className="font-semibold hover:underline"
          >
            Yes
          </button>
          <button
            type="button"
            aria-label="Cancel delete chat"
            onClick={() => setConfirmingDelete(false)}
            className="text-[var(--text-muted)] hover:underline ml-1"
          >
            No
          </button>
        </div>
      ) : (
        <button
          type="button"
          aria-label="Delete chat"
          title="Delete chat"
          disabled={!activeSessionId}
          onClick={() => setConfirmingDelete(true)}
          className={`${btnClass} hover:text-rose-500`}
        >
          <Trash2 className="w-3.5 h-3.5" />
        </button>
      )}
    </div>
  );
};
