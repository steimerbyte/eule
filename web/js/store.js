// Client-side application store (me, cameras, UI preferences).

const LS_KEYS = {
  columns: 'cameraHub.live.columns',
  fit: 'cameraHub.live.fit',
  sidebar: 'cameraHub.sidebar.collapsed',
  mediaKind: 'cameraHub.media.kind',
};

function readNumber(key, fallback, allowed) {
  try {
    const raw = Number(localStorage.getItem(key));
    return allowed.includes(raw) ? raw : fallback;
  } catch {
    return fallback;
  }
}

function readString(key, fallback) {
  try {
    return localStorage.getItem(key) || fallback;
  } catch {
    return fallback;
  }
}

function write(key, value) {
  try {
    localStorage.setItem(key, String(value));
  } catch {
    // storage may be unavailable (private mode); ignore
  }
}

export const store = {
  state: {
    me: null,
    camerasLoaded: false,
    columns: readNumber(LS_KEYS.columns, 2, [1, 2, 3, 4]),
    fit: readString(LS_KEYS.fit, 'contain') === 'cover' ? 'cover' : 'contain',
    sidebarCollapsed: readString(LS_KEYS.sidebar, '') === '1',
    csrfToken: '',
  },
  listeners: new Set(),

  subscribe(fn) {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  },

  emit() {
    for (const fn of this.listeners) {
      try {
        fn(this.state);
      } catch (err) {
        console.error('store listener failed', err);
      }
    }
  },

  setMe(me) {
    this.state.me = me;
    this.state.csrfToken = me?.csrf_token || me?.csrfToken || this.state.csrfToken || '';
    this.emit();
  },

  setCsrfToken(token) {
    if (token) this.state.csrfToken = token;
  },

  setColumns(cols) {
    this.state.columns = cols;
    write(LS_KEYS.columns, cols);
    this.emit();
  },

  setFit(fit) {
    this.state.fit = fit === 'cover' ? 'cover' : 'contain';
    write(LS_KEYS.fit, this.state.fit);
    this.emit();
  },

  setSidebarCollapsed(collapsed) {
    this.state.sidebarCollapsed = Boolean(collapsed);
    write(LS_KEYS.sidebar, collapsed ? '1' : '0');
    this.emit();
  },

  rememberMediaKind(kind) {
    write(LS_KEYS.mediaKind, kind);
  },

  rememberedMediaKind() {
    return readString(LS_KEYS.mediaKind, 'pictures') === 'movies' ? 'movies' : 'pictures';
  },
};

export function me() {
  return store.state.me;
}

export function isAuthenticated(meState = store.state.me) {
  return Boolean(meState?.authenticated);
}

export function currentUser(meState = store.state.me) {
  return meState?.user || null;
}

export function isGuest(meState = store.state.me) {
  return currentUser(meState)?.role === 'guest';
}

/** Capability check against /me user.capabilities (object of booleans). */
export function hasCapability(name, meState = store.state.me) {
  const user = meState?.user;
  if (!user) return false;
  if (user.role === 'admin') return true;
  if (user.capabilities && typeof user.capabilities === 'object' && !Array.isArray(user.capabilities)) {
    return user.capabilities[name] === true;
  }
  if (Array.isArray(user.capabilities)) return user.capabilities.includes(name) || user.capabilities.includes('admin');
  return false;
}

/** Admin or anonymous-admin (auth explicitly disabled) has full access. */
export function isAdmin(meState = store.state.me) {
  if (!meState) return false;
  const user = meState.user;
  if (user?.role === 'admin') return true;
  if (user?.role === 'guest') return false;
  if (meState.auth_enabled === false && meState.authenticated) return true;
  return false;
}

export function canWrite() {
  return isAdmin();
}

export function roleLabel(user) {
  if (!user) return 'Offener Zugriff';
  if (user.role === 'admin') return 'Administrator';
  if (user.role === 'guest') return 'Gast (nur Lesen)';
  return user.role || 'Benutzer';
}

export function authDisabled() {
  return store.state.me?.auth_enabled === false;
}

export function displayName(meState = store.state.me) {
  return currentUser(meState)?.username || (authDisabled() ? 'Offen' : '');
}
