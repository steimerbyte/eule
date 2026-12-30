// API client for /api/v1 with CSRF handling and JSON error normalization.
import { store } from './store.js';

const API_BASE = '/api/v1';

export class ApiError extends Error {
  constructor(message, status = 0, payload = null) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.payload = payload;
  }
}

function buildUrl(path, query) {
  let url = path.startsWith('/api/') ? path : `${API_BASE}${path}`;
  if (query && typeof query === 'object') {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(query)) {
      if (value === undefined || value === null || value === '') continue;
      params.set(key, String(value));
    }
    const qs = params.toString();
    if (qs) url += (url.includes('?') ? '&' : '?') + qs;
  }
  return url;
}

async function readError(response) {
  let payload = null;
  try {
    const ct = response.headers.get('content-type') || '';
    if (ct.includes('application/json')) payload = await response.json();
    else {
      const text = await response.text();
      if (text) payload = { error: text.slice(0, 300) };
    }
  } catch {
    payload = null;
  }
  const message = payload?.error || payload?.message || `Anfrage fehlgeschlagen (HTTP ${response.status})`;
  return new ApiError(message, response.status, payload);
}

function notifyUnauthorized(path) {
  const isAuthPath = path.startsWith('/auth/') || path === '/me' || path === '/setup' || path.startsWith('/setup/');
  if (!isAuthPath) {
    window.dispatchEvent(new CustomEvent('camera-hub:unauthorized'));
  }
}

/**
 * api('/cameras', { method: 'POST', body: {...}, query: {...} })
 * Returns parsed JSON (or raw Response when raw: true; or Blob when blob: true).
 */
export async function api(path, options = {}) {
  const { method = 'GET', body, query, headers = {}, signal, raw = false, blob = false, form = false, timeout = 30000 } = options;
  const url = buildUrl(path, query);
  const init = {
    method,
    credentials: 'same-origin',
    headers: { Accept: 'application/json', ...headers },
    signal,
  };
  if (body !== undefined && body !== null) {
    if (form || body instanceof FormData || body instanceof Blob || body instanceof ArrayBuffer || body instanceof URLSearchParams || typeof body === 'string') {
      init.body = body;
    } else {
      init.body = JSON.stringify(body);
      init.headers['Content-Type'] = 'application/json';
    }
  }
  const upper = method.toUpperCase();
  if (!['GET', 'HEAD', 'OPTIONS'].includes(upper)) {
    const token = store.state.csrfToken || '';
    if (token && !init.headers['X-CSRF-Token']) init.headers['X-CSRF-Token'] = token;
  }

  let timer = null;
  let controller = null;
  if (!signal && timeout && timeout > 0) {
    controller = new AbortController();
    init.signal = controller.signal;
    timer = setTimeout(() => controller.abort(), timeout);
  }

  let response;
  try {
    response = await fetch(url, init);
  } catch (err) {
    if (err?.name === 'AbortError') {
      if (signal?.aborted) throw err;
      throw new ApiError('Zeitüberschreitung – der Server antwortet nicht.', 0);
    }
    throw new ApiError('Server nicht erreichbar. Bitte Verbindung prüfen.', 0);
  } finally {
    clearTimeout(timer);
  }

  if (response.status === 401) {
    notifyUnauthorized(path);
  }

  if (!response.ok) {
    throw await readError(response);
  }

  if (raw) return response;
  if (blob) return await response.blob();

  const ct = response.headers.get('content-type') || '';
  if (response.status === 204) return null;
  if (ct.includes('application/json')) {
    try {
      return await response.json();
    } catch {
      return null;
    }
  }
  return await response.text();
}

export const http = {
  get: (path, opts = {}) => api(path, { ...opts, method: 'GET' }),
  post: (path, body, opts = {}) => api(path, { ...opts, method: 'POST', body }),
  put: (path, body, opts = {}) => api(path, { ...opts, method: 'PUT', body }),
  del: (path, opts = {}) => api(path, { ...opts, method: 'DELETE' }),
};

export function filenameFromDisposition(header, fallback) {
  if (!header) return fallback;
  const utf8 = /filename\*=UTF-8''([^;]+)/i.exec(header);
  if (utf8) {
    try {
      return decodeURIComponent(utf8[1].trim());
    } catch {
      return utf8[1].trim();
    }
  }
  const plain = /filename="?([^";]+)"?/i.exec(header);
  return plain ? plain[1].trim() : fallback;
}

export async function downloadPost(path, { method = 'POST', body, fallbackName = 'download', query, headers = {} } = {}) {
  const response = await api(path, { method, body, raw: true, query, headers, timeout: 120000 });
  const blob = await response.blob();
  const name = filenameFromDisposition(response.headers.get('content-disposition'), fallbackName);
  triggerDownload(blob, name);
  return name;
}

export function triggerDownload(target, filename) {
  const isBlob = typeof Blob !== 'undefined' && target instanceof Blob;
  const url = isBlob ? URL.createObjectURL(target) : target;
  const a = document.createElement('a');
  a.href = url;
  if (filename) a.download = filename;
  a.rel = 'noopener';
  a.style.display = 'none';
  document.body.appendChild(a);
  try {
    a.click();
  } finally {
    a.remove();
    if (isBlob) setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
}

export function downloadUrl(url, filename) {
  triggerDownload(url, filename);
}

export async function apiFetch(path, options = {}) {
  return api(path, { ...options });
}

export { API_BASE };
