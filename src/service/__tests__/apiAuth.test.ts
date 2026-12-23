import test from 'node:test';
import assert from 'node:assert/strict';
import {
  authHeaders,
  clearApiToken,
  getApiToken,
  initApiTokenFromUrl,
  setApiToken,
} from '../apiAuth.ts';

function setupEnv(search = '', hash = ''): Map<string, string> {
  const store = new Map<string, string>();
  (globalThis as any).sessionStorage = {
    getItem(key: string) {
      return store.get(key) ?? null;
    },
    setItem(key: string, value: string) {
      store.set(key, value);
    },
    removeItem(key: string) {
      store.delete(key);
    },
  };
  (globalThis as any).window = {
    location: { pathname: '/app', search, hash },
    history: { replaceState() {} },
  };
  return store;
}

test('set/get/clear token round-trips through sessionStorage', () => {
  setupEnv();
  setApiToken('  abc123  ');
  assert.equal(getApiToken(), 'abc123');
  assert.deepEqual(authHeaders(), { Authorization: 'Bearer abc123' });
  clearApiToken();
  assert.equal(getApiToken(), '');
  assert.deepEqual(authHeaders(), {});
});

test('initApiTokenFromUrl ignores legacy query tokens', () => {
  const store = setupEnv('?apiToken=secret&keep=1');
  let replaced = '';
  (globalThis as any).window.history.replaceState = (_state: unknown, _title: string, url: string) => {
    replaced = url;
  };
  initApiTokenFromUrl();
  assert.equal(store.get('silica.api.token.v1'), undefined);
  assert.equal(replaced, '');
});

test('initApiTokenFromUrl reads fragment token and strips it without touching query', () => {
  const store = setupEnv('?keep=1', '#apiToken=frag-secret&tab=chat');
  let replaced = '';
  (globalThis as any).window.history.replaceState = (_state: unknown, _title: string, url: string) => {
    replaced = url;
  };
  initApiTokenFromUrl();
  assert.equal(store.get('silica.api.token.v1'), 'frag-secret');
  assert.equal(replaced, '/app?keep=1#tab=chat');
});

test('initApiTokenFromUrl strips a fragment token with no other params', () => {
  const store = setupEnv('?keep=1', '#apiToken=only');
  let replaced = '';
  (globalThis as any).window.history.replaceState = (_state: unknown, _title: string, url: string) => {
    replaced = url;
  };
  initApiTokenFromUrl();
  assert.equal(store.get('silica.api.token.v1'), 'only');
  assert.equal(replaced, '/app?keep=1');
});
