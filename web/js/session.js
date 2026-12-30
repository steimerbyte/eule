// Session helpers around /me, login/logout and setup.
import { api, ApiError } from './api.js';
import { store } from './store.js';

export async function refreshMe() {
  try {
    const data = await api('/me');
    const me = {
      authenticated: Boolean(data?.authenticated),
      auth_enabled: data?.auth_enabled !== false,
      setup_required: Boolean(data?.setup_required),
      user: data?.user || null,
      csrf_token: data?.csrf_token || data?.csrfToken || '',
    };
    store.setMe(me);
    return me;
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) {
      const me = { authenticated: false, auth_enabled: true, setup_required: false, user: null, csrf_token: '' };
      store.setMe(me);
      return me;
    }
    throw err;
  }
}

export async function login(username, password) {
  const result = await api('/auth/login', { method: 'POST', body: { username, password } });
  store.setCsrfToken(result?.csrf_token);
  await refreshMe();
  return result;
}

export async function logout() {
  try {
    await api('/auth/logout', { method: 'POST' });
  } finally {
    store.setCsrfToken('');
    await refreshMe().catch(() => {});
  }
}

export async function completeSetup(payload) {
  return api('/setup', { method: 'POST', body: payload });
}

export async function fetchSetupStatus() {
  return api('/setup/status');
}
