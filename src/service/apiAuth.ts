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
    // Preferred: fragment (`#apiToken=...`) never leaves the browser in the
    // HTTP request line, access logs, or Referer headers. Query param remains
    // accepted for older links and is stripped immediately.
    const hash = window.location.hash.startsWith('#')
      ? new URLSearchParams(window.location.hash.slice(1))
      : new URLSearchParams();
    const query = new URLSearchParams(window.location.search);
    const token = hash.get('apiToken') || query.get('apiToken');
    if (!token) return;
    setApiToken(token);
    hash.delete('apiToken');
    query.delete('apiToken');
    const hashStr = hash.toString();
    const queryStr = query.toString();
    window.history.replaceState(
      {},
      '',
      `${window.location.pathname}${queryStr ? `?${queryStr}` : ''}${hashStr ? `#${hashStr}` : ''}`,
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
  if (response.status === 401 && typeof window !== 'undefined') {
    clearApiToken();
    window.dispatchEvent(new Event(API_UNAUTHORIZED_EVENT));
  }
  return response;
}
