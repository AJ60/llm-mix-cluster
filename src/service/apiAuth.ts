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
    const params = new URLSearchParams(window.location.search);
    const token = params.get('apiToken');
    if (token) {
      setApiToken(token);
      params.delete('apiToken');
      const query = params.toString();
      window.history.replaceState({}, '', `${window.location.pathname}${query ? `?${query}` : ''}`);
    }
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
