import { apiFetch } from './apiAuth';
import { ChatTurn } from '../domain/chatStateCache';

export interface ChatSessionSummary {
  id: string;
  modelId: string;
  title: string;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
}

export interface ChatSessionDetail extends ChatSessionSummary {
  messages: ChatTurn[];
}

async function readJson<T>(res: Response): Promise<T> {
  const data = (await res.json().catch(() => ({}))) as T & { error?: string };
  if (!res.ok) {
    throw new Error(data.error || `Chat session request failed (HTTP ${res.status}).`);
  }
  return data;
}

export async function listChatSessions(modelId: string): Promise<ChatSessionSummary[]> {
  const data = await readJson<{ sessions: ChatSessionSummary[] }>(
    await apiFetch(`/api/chat/sessions?modelId=${encodeURIComponent(modelId)}`)
  );
  return data.sessions ?? [];
}

export async function createChatSession(
  modelId: string,
  title?: string,
  messages: ChatTurn[] = []
): Promise<ChatSessionDetail> {
  const data = await readJson<{ session: ChatSessionDetail }>(
    await apiFetch('/api/chat/sessions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ modelId, title, messages }),
    })
  );
  return data.session;
}

export async function getChatSession(id: string): Promise<ChatSessionDetail> {
  const data = await readJson<{ session: ChatSessionDetail }>(
    await apiFetch(`/api/chat/sessions/${encodeURIComponent(id)}`)
  );
  return data.session;
}

export async function saveChatSession(
  id: string,
  patch: { title?: string; messages?: ChatTurn[] }
): Promise<ChatSessionDetail> {
  const data = await readJson<{ session: ChatSessionDetail }>(
    await apiFetch(`/api/chat/sessions/${encodeURIComponent(id)}`, {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(patch),
    })
  );
  return data.session;
}

export async function deleteChatSession(id: string): Promise<boolean> {
  const data = await readJson<{ removed: boolean }>(
    await apiFetch(`/api/chat/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' })
  );
  return data.removed;
}
