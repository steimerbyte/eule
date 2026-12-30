// History API SPA router with link interception and route matching.

const ROUTES = [
  { name: 'root', pattern: /^\/$/ },
  { name: 'login', pattern: /^\/login\/?$/ },
  { name: 'setup', pattern: /^\/setup\/?$/ },
  { name: 'live', pattern: /^\/live\/?$/ },
  { name: 'live-single', pattern: /^\/live\/([^/]+)\/?$/, keys: ['id'] },
  { name: 'media', pattern: /^\/media\/?$/ },
  { name: 'cameras', pattern: /^\/cameras\/?$/ },
  { name: 'camera-settings-redirect', pattern: /^\/cameras\/([^/]+)\/?$/, keys: ['id'] },
  { name: 'camera-settings-advanced', pattern: /^\/cameras\/([^/]+)\/advanced\/?$/, keys: ['id'] },
  { name: 'camera-settings', pattern: /^\/cameras\/([^/]+)\/([^/]+)\/?$/, keys: ['id', 'tab'] },
  { name: 'automations', pattern: /^\/automations\/?$/ },
  { name: 'system', pattern: /^\/system\/?$/ },
];

let onChangeHandler = null;
let navigationGuard = null;
let initialized = false;

/** Register an async guard: (toPath) => boolean|Promise<boolean>. */
export function setNavigationGuard(guard) {
  navigationGuard = guard;
}

export function matchRoute(pathname) {
  for (const route of ROUTES) {
    const match = route.pattern.exec(pathname);
    if (match) {
      const params = {};
      (route.keys || []).forEach((key, index) => {
        params[key] = decodeURIComponent(match[index + 1] || '');
      });
      return { name: route.name, params };
    }
  }
  return { name: 'not-found', params: {} };
}

export function currentLocation() {
  const url = new URL(window.location.href);
  return {
    pathname: url.pathname,
    search: url.search,
    hash: url.hash,
    query: Object.fromEntries(url.searchParams.entries()),
  };
}

export async function navigate(to, { replace = false } = {}) {
  const target = new URL(to, window.location.origin);
  const next = `${target.pathname}${target.search}${target.hash}`;
  const current = `${window.location.pathname}${window.location.search}${window.location.hash}`;
  if (next === current) return;
  if (navigationGuard) {
    let allowed = false;
    try {
      allowed = await navigationGuard(next);
    } catch {
      allowed = false;
    }
    if (!allowed) return;
    // A guard may have triggered another navigation/redirect; only continue if still safe.
    if (window.location.pathname + window.location.search + window.location.hash === next) return;
  }
  if (replace) window.history.replaceState({}, '', next);
  else window.history.pushState({}, '', next);
  onChangeHandler?.();
}

export function back(fallback = '/live') {
  if (window.history.length > 1) window.history.back();
  else navigate(fallback);
}

export function initRouter(handler) {
  onChangeHandler = handler;
  if (initialized) return;
  initialized = true;

  window.addEventListener('popstate', () => {
    // popstate already changed the URL; the active page cleanup runs in route render.
    onChangeHandler?.();
  });

  document.addEventListener('click', (event) => {
    if (event.defaultPrevented) return;
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const anchor = event.target instanceof Element ? event.target.closest('a[href]') : null;
    if (!anchor) return;
    if (anchor.target && anchor.target !== '_self') return;
    if (anchor.hasAttribute('download') || anchor.dataset.native !== undefined) return;
    const rawHref = anchor.getAttribute('href') || '';
    if (!rawHref.startsWith('/') || rawHref.startsWith('//')) return;
    if (/^\/(api|css|js)\//.test(rawHref) || /\.(svg|png|jpg|jpeg|zip|mp4|tar\.gz|mjpg)(\?|$)/i.test(rawHref)) return;
    let url;
    try {
      url = new URL(anchor.href, window.location.origin);
    } catch {
      return;
    }
    if (url.origin !== window.location.origin) return;
    // Same-page hash link: let browser handle it.
    if (url.pathname === window.location.pathname && url.search === window.location.search && url.hash) return;
    event.preventDefault();
    navigate(`${url.pathname}${url.search}${url.hash}`);
  });
}

export function routeToPath(name, params = {}) {
  switch (name) {
    case 'live': return '/live';
    case 'live-single': return `/live/${encodeURIComponent(params.id)}`;
    case 'media': return '/media';
    case 'cameras': return '/cameras';
    case 'camera-settings': {
      const tab = params.tab === 'advanced' ? 'actions' : (params.tab || 'general');
      return `/cameras/${encodeURIComponent(params.id)}/${encodeURIComponent(tab)}`;
    }
    case 'automations': return '/automations';
    case 'system': return '/system';
    case 'login': return '/login';
    case 'setup': return '/setup';
    default: return '/live';
  }
}
