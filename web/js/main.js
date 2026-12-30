// Application bootstrap: session check, shell, routing and global error boundary.
import { initRouter, matchRoute, currentLocation, navigate } from './router.js';
import { refreshMe, logout } from './session.js';
import { store, isAdmin, isGuest, currentUser, roleLabel, authDisabled } from './store.js';
import { ApiError } from './api.js';
import { icon } from './icons.js';
import { esc, skeletonPageHtml, errorStateHtml, copyToClipboard } from './dom.js';
import { toast, toastError, toastInfo } from './toast.js';

import * as loginPage from './pages/login.js';
import * as setupPage from './pages/setup.js';
import * as livePage from './pages/live.js';
import * as mediaPage from './pages/media.js';
import * as camerasPage from './pages/cameras.js';
import * as cameraSettingsPage from './pages/camera-settings.js';
import * as automationsPage from './pages/automations.js';
import * as systemPage from './pages/system.js';

const NAV_ITEMS = [
  { id: 'live', href: '/live', label: 'Live', icon: 'video' },
  { id: 'media', href: '/media', label: 'Medien', icon: 'image' },
  { id: 'cameras', href: '/cameras', label: 'Kameras', icon: 'camera' },
  { id: 'automations', href: '/automations', label: 'Automationen', icon: 'zap' },
  { id: 'system', href: '/system', label: 'System', icon: 'server' },
];

const PAGES = {
  live: livePage,
  'live-single': livePage,
  media: mediaPage,
  cameras: camerasPage,
  'camera-settings': cameraSettingsPage,
  automations: automationsPage,
  system: systemPage,
};

const appEl = document.getElementById('app');

let shellEl = null;
let shellKey = '';
let currentCleanup = null;
let renderSeq = 0;
let activeAbort = null;
let unauthorizedPending = false;
let listenersBound = false;
let lastErrorToastAt = 0;

function brandMark() {
  return `<span class="brand-mark" aria-hidden="true"><img src="/assets/eule-logo.svg" alt="" width="36" height="36"></span>`;
}

function navLinkHtml(item, mobile = false) {
  return `<a href="${item.href}" class="${mobile ? 'bottom-nav-item' : 'nav-item'}" data-nav="${item.id}">${icon(item.icon)}<span>${esc(item.label)}</span></a>`;
}

function shellKeyFor(me) {
  return `${me?.authenticated ? '1' : '0'}|${me?.user?.username || ''}|${me?.user?.role || ''}|${me?.auth_enabled ? '1' : '0'}`;
}

function shellHtml(me) {
  const user = currentUser(me);
  const authenticated = Boolean(me?.authenticated) && me?.auth_enabled !== false;
  const username = user?.username || (me?.auth_enabled === false ? 'Offen' : 'Gast');
  const initials = username.slice(0, 2).toUpperCase();
  const collapsed = store.state.sidebarCollapsed;
  const banner = me?.auth_enabled === false
    ? `<div class="auth-off-banner" role="status">${icon('shieldOff')}<span>Authentifizierung aus – jeder im Netzwerk hat vollen Zugriff.</span><a href="/system#auth">Sicherheitseinstellungen</a></div>`
    : '';
  return `
    <div class="app-shell ${collapsed ? 'is-collapsed' : ''}">
      <aside class="sidebar" aria-label="Seitenleiste">
        <a class="sidebar-brand" href="/live" aria-label="Eule – zur Live-Ansicht">
          ${brandMark()}
          <span class="brand-text">
            <span class="brand-name">Eule</span>
            <span class="brand-sub">Weitblick</span>
          </span>
        </a>
        <nav class="sidebar-nav" aria-label="Hauptnavigation">
          <div class="nav-label">Überblick</div>
          ${NAV_ITEMS.map((item) => navLinkHtml(item)).join('')}
        </nav>
        <div class="sidebar-footer">
          <button type="button" class="btn btn-ghost btn-sm sidebar-collapse" data-action="toggle-sidebar" aria-label="Seitenleiste einklappen" title="Seitenleiste ein-/ausklappen">
            ${icon('panelLeft')}<span>Einklappen</span>
          </button>
          <div class="sidebar-user" title="${esc(username)}">
            <span class="user-avatar" aria-hidden="true">${esc(initials)}</span>
            <span class="user-meta">
              <span class="user-name truncate">${esc(username)}</span>
              <span class="user-role truncate">${esc(roleLabel(user))}</span>
            </span>
          </div>
          ${authenticated ? `<button type="button" class="btn btn-ghost btn-sm" data-action="logout">${icon('logOut')}<span>Abmelden</span></button>` : ''}
        </div>
      </aside>
      <div class="app-main">
        <header class="topbar" aria-label="Kontextleiste">
          <div class="topbar-context">
            <span class="context-section" id="context-section">Live</span>
            <span class="context-sep" id="context-sep" hidden>/</span>
            <span class="context-detail" id="context-detail"></span>
          </div>
          <div class="topbar-actions" id="topbar-actions"></div>
        </header>
        <div class="mobile-topbar">
          <a class="mobile-brand" href="/live" aria-label="Eule – zur Live-Ansicht">
            ${brandMark()}<span>Eule</span>
          </a>
          <div class="topbar-actions">
            ${authenticated ? `<button type="button" class="icon-button" data-action="logout" aria-label="Abmelden" title="Abmelden">${icon('logOut')}</button>` : ''}
          </div>
        </div>
        ${banner}
        <main id="main-content" class="page" tabindex="-1">
          <div id="page-root"></div>
        </main>
      </div>
      <nav class="bottom-nav" aria-label="Mobile Navigation">
        ${NAV_ITEMS.map((item) => navLinkHtml(item, true)).join('')}
      </nav>
    </div>`;
}

function ensureShell() {
  const me = store.state.me;
  const key = shellKeyFor(me);
  if (shellEl && shellKey === key && shellEl.isConnected) return;
  shellKey = key;
  appEl.innerHTML = shellHtml(me);
  shellEl = appEl.querySelector('.app-shell');
  bindShellEvents();
}

function bindShellEvents() {
  shellEl.addEventListener('click', (event) => {
    const target = event.target instanceof Element ? event.target.closest('[data-action]') : null;
    if (!target) return;
    const action = target.dataset.action;
    if (action === 'toggle-sidebar') {
      const next = !store.state.sidebarCollapsed;
      store.setSidebarCollapsed(next);
      shellEl.classList.toggle('is-collapsed', next);
      target.setAttribute('aria-label', next ? 'Seitenleiste ausklappen' : 'Seitenleiste einklappen');
      const label = target.querySelector('span');
      if (label) label.textContent = next ? 'Ausklappen' : 'Einklappen';
    } else if (action === 'logout') {
      handleLogout();
    }
  });
}

async function handleLogout() {
  try {
    await logout();
    toastInfo('Abgemeldet.');
    navigate('/login', { replace: true });
  } catch (err) {
    toastError(err?.message || 'Abmelden fehlgeschlagen.');
  }
}

function setActiveNav(sectionId) {
  document.querySelectorAll('[data-nav]').forEach((node) => {
    if (node.dataset.nav === sectionId) node.setAttribute('aria-current', 'page');
    else node.removeAttribute('aria-current');
  });
}

function setContext({ section = '', detail = '' } = {}) {
  const sectionEl = document.getElementById('context-section');
  const detailEl = document.getElementById('context-detail');
  const sepEl = document.getElementById('context-sep');
  if (sectionEl) sectionEl.textContent = section || 'Eule';
  if (detailEl) detailEl.textContent = detail || '';
  if (sepEl) sepEl.hidden = !detail;
}

function runCleanup() {
  if (typeof currentCleanup === 'function') {
    try {
      currentCleanup();
    } catch (err) {
      console.error('cleanup failed', err);
    }
  }
  currentCleanup = null;
}

function renderFatal(title, message, retry) {
  appEl.innerHTML = `
    <div class="auth-shell">
      <div class="auth-card auth-card-wide">
        <div class="auth-head">
          <span class="brand-mark" aria-hidden="true" style="width:56px;height:56px;border-radius:17px;display:grid;place-items:center;background:var(--danger-soft);border:1px solid var(--border-danger);color:var(--danger)">${icon('alertTriangle')}</span>
          <h1 class="auth-title">${esc(title)}</h1>
          <p class="auth-subtitle">${esc(message)}</p>
        </div>
        ${retry ? `<button type="button" class="btn btn-primary btn-block" id="fatal-retry">${icon('refresh')}<span>Erneut versuchen</span></button>` : ''}
      </div>
    </div>`;
  if (retry) {
    appEl.querySelector('#fatal-retry')?.addEventListener('click', () => retry());
  }
}

async function handleUnauthorized() {
  if (unauthorizedPending) return;
  unauthorizedPending = true;
  try {
    const wasAuthenticated = Boolean(store.state.me?.authenticated);
    const me = await refreshMe();
    if (wasAuthenticated && me.auth_enabled) {
      toastInfo('Sitzung abgelaufen – bitte erneut anmelden.');
    }
    if (me.setup_required) navigate('/setup', { replace: true });
    else if (me.auth_enabled && !me.authenticated) navigate('/login', { replace: true });
    else renderRoute();
  } catch {
    navigate('/login', { replace: true });
  } finally {
    setTimeout(() => { unauthorizedPending = false; }, 400);
  }
}

function reportGlobalError(error) {
  console.error('Global error:', error);
  const now = Date.now();
  if (now - lastErrorToastAt < 2500) return;
  lastErrorToastAt = now;
  const message = error?.message || 'Unbekannter Fehler';
  toastError(`Unerwarteter Fehler: ${message}`);
}

async function renderAuthPage(routeName, loc, seq) {
  runCleanup();
  activeAbort?.abort();
  const controller = new AbortController();
  activeAbort = controller;
  shellKey = '';
  shellEl = null;
  const modulePage = routeName === 'login' ? loginPage : setupPage;
  document.title = `${routeName === 'login' ? 'Anmeldung' : 'Ersteinrichtung'} · Eule`;
  try {
    const result = await modulePage.render({
      query: loc.query,
      hash: loc.hash,
      navigate,
      signal: controller.signal,
    });
    if (seq !== renderSeq || controller.signal.aborted) {
      result?.cleanup?.();
      return;
    }
    appEl.innerHTML = '';
    appEl.appendChild(result.node);
    currentCleanup = result.cleanup || null;
  } catch (err) {
    if (seq !== renderSeq || err?.name === 'AbortError') return;
    appEl.innerHTML = '';
    appEl.appendChild(loginPage.renderFatal?.(err?.message) || (() => {
      const node = document.createElement('div');
      node.textContent = err?.message || 'Fehler';
      return node;
    })());
  }
}

async function renderRoute() {
  const seq = ++renderSeq;
  const loc = currentLocation();
  const route = matchRoute(loc.pathname);
  let me = store.state.me;

  if (me?.setup_required) {
    if (route.name !== 'setup') {
      navigate('/setup', { replace: true });
      return;
    }
    await renderAuthPage('setup', loc, seq);
    return;
  }
  if (route.name === 'setup') {
    navigate(me?.authenticated ? '/live' : '/login', { replace: true });
    return;
  }
  if (route.name === 'login') {
    if (me?.authenticated) {
      navigate('/live', { replace: true });
      return;
    }
    if (me?.auth_enabled === false) {
      navigate('/live', { replace: true });
      return;
    }
    await renderAuthPage('login', loc, seq);
    return;
  }
  if (route.name === 'root' || route.name === 'not-found') {
    navigate(me?.auth_enabled !== false && !me?.authenticated ? '/login' : '/live', { replace: true });
    return;
  }
  if (me?.auth_enabled !== false && !me?.authenticated) {
    navigate('/login', { replace: true });
    return;
  }
  if (route.name === 'camera-settings-redirect') {
    navigate(`/cameras/${encodeURIComponent(route.params.id)}/general`, { replace: true });
    return;
  }
  if (route.name === 'camera-settings-advanced') {
    navigate(`/cameras/${encodeURIComponent(route.params.id)}/actions`, { replace: true });
    return;
  }

  const pageModule = PAGES[route.name];
  if (!pageModule) {
    navigate('/live', { replace: true });
    return;
  }

  ensureShell();
  const sectionMap = {
    live: 'live', 'live-single': 'live', media: 'media', cameras: 'cameras',
    'camera-settings': 'cameras', automations: 'automations', system: 'system',
  };
  const section = sectionMap[route.name] || '';
  setActiveNav(section);
  setContext({ section: NAV_ITEMS.find((item) => item.id === section)?.label || 'Eule', detail: '' });

  const pageRoot = document.getElementById('page-root');
  pageRoot.innerHTML = skeletonPageHtml();
  runCleanup();
  activeAbort?.abort();
  const controller = new AbortController();
  activeAbort = controller;

  try {
    const result = await pageModule.render({
      route,
      params: route.params,
      query: loc.query,
      hash: loc.hash,
      navigate,
      signal: controller.signal,
      me,
      isAdmin: isAdmin(),
      isGuest: isGuest(),
    });
    if (seq !== renderSeq || controller.signal.aborted) {
      result?.cleanup?.();
      return;
    }
    pageRoot.replaceChildren(result.node);
    currentCleanup = result.cleanup || null;
    document.title = `${result.title || 'Eule'} · Eule`;
    if (result.context) setContext(result.context);
  } catch (err) {
    if (err?.name === 'AbortError' || seq !== renderSeq) return;
    if (err instanceof ApiError && err.status === 401) return;
    if (err instanceof ApiError && err.status === 403) {
      pageRoot.innerHTML = errorStateHtml({
        title: 'Kein Zugriff',
        text: err.message || 'Du hast keine Berechtigung für diesen Bereich.',
        retryLabel: 'Zur Live-Ansicht',
        retryId: 'forbidden-home',
      });
      pageRoot.querySelector('#forbidden-home')?.addEventListener('click', () => navigate('/live'));
      return;
    }
    pageRoot.innerHTML = errorStateHtml({
      title: 'Seite konnte nicht geladen werden',
      text: err?.message || 'Unbekannter Fehler beim Laden.',
      retryLabel: 'Erneut versuchen',
      retryId: 'page-retry',
    });
    pageRoot.querySelector('#page-retry')?.addEventListener('click', () => renderRoute());
  }
}

async function boot() {
  document.addEventListener('click', (event) => {
    const copyBtn = event.target instanceof Element ? event.target.closest('[data-copy]') : null;
    if (!copyBtn) return;
    const text = copyBtn.dataset.copy || copyBtn.closest('[data-copy-root]')?.querySelector('[data-copy-value]')?.textContent || '';
    if (!text) return;
    copyToClipboard(text).then((ok) => {
      if (ok) toast('In die Zwischenablage kopiert.', 'success', { duration: 2500 });
      else toastError('Kopieren nicht möglich.');
    });
  });

  if (!listenersBound) {
    listenersBound = true;
    initRouter(renderRoute);
    window.addEventListener('camera-hub:unauthorized', handleUnauthorized);
    window.addEventListener('camera-hub:session-changed', async () => {
      try {
        await refreshMe();
      } catch {
        // keep last known state; route guard handles auth
      }
      shellKey = '';
      renderRoute();
    });
    window.addEventListener('error', (event) => reportGlobalError(event.error || new Error(event.message)));
    window.addEventListener('unhandledrejection', (event) => {
      if (event.reason?.name === 'AbortError') return;
      reportGlobalError(event.reason);
    });
  }

  try {
    await refreshMe();
  } catch (err) {
    renderFatal('Eule nicht erreichbar', err?.message || 'Der Server antwortet nicht. Bitte Verbindung prüfen und erneut versuchen.', boot);
    return;
  }
  renderRoute();
}

// Exposed for tests / debugging only (harmless).
window.__cameraHub = { store, navigate };

boot();
