const TOKEN_KEY = 'silica.api.token.v1';

export function setApiToken(token: string): void {
  try {
    if (token.trim()) sessionStorage.setItem(TOKEN_KEY, token.trim());
  } catch {
    // storage unavailable
  }
}

export function clearApiToken(): void {
  try {
    sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    // storage unavailable
  }
}

export function getApiToken(): string {
  try {
    return sessionStorage.getItem(TOKEN_KEY) || '';
  } catch {
    return '';
  }
}

export function initApiTokenFromUrl(): void {
  if (typeof window === 'undefined') return;
  try {
    // Fragment only (`#apiToken=...`): never sent in HTTP request lines,
    // access logs, or Referer headers. Legacy `?apiToken=` query links are
    // intentionally no longer accepted.
    const hash = window.location.hash.startsWith('#')
      ? new URLSearchParams(window.location.hash.slice(1))
      : new URLSearchParams();
    const token = hash.get('apiToken');
    if (!token) return;
    setApiToken(token);
    hash.delete('apiToken');
    const hashStr = hash.toString();
    window.history.replaceState(
      {},
      '',
      `${window.location.pathname}${window.location.search}${hashStr ? `#${hashStr}` : ''}`,
    );
  } catch {
    // ignore
  }
}

export function authHeaders(): Record<string, string> {
  const token = getApiToken();
  return token ? { Authorization: `Bearer ${token}` } : {};
}

export const API_UNAUTHORIZED_EVENT = 'silica:unauthorized';
export const API_AUTH_CHANGED_EVENT = 'silica:auth-changed';

export async function apiFetch(input: string, init?: RequestInit): Promise<Response> {
  const headers = new Headers(init?.headers);
  for (const [key, value] of Object.entries(authHeaders())) headers.set(key, value);
  const response = await fetch(input, { ...init, headers });
  if (
    typeof window !== 'undefined' &&
    (response.status === 401 || (response.status === 403 && Boolean(getApiToken())))
  ) {
    clearApiToken();
    window.dispatchEvent(new Event(API_UNAUTHORIZED_EVENT));
  }
  return response;
}
