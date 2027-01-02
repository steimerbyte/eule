// Live page (/live and /live/:id): camera grid, MJPEG streams with reconnect/backoff,
// snapshot fallback, action dock, single view and compact system widget.
import { el, esc, emptyStateHtml, loadImageWithRetry } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';
import { store } from '../store.js';
import { toastSuccess, toastError } from '../toast.js';
import { fmtRelative, fmtDateTime as fmtDT } from '../format.js';
import { createSystemWidget } from '../islands/system-widget.js';
import { openCleanStage } from '../islands/clean-stage.js';
import { createVoiceControl } from '../islands/voice-ptt.js';

const TYPE_LABELS = { local: 'Lokal', netcam: 'Netzwerk', mjpeg: 'MJPEG' };
const STREAM_WATCHDOG_INTERVAL_MS = 1000;

// Shared wording/icons for all direct live view options (tile dock, single dock, grid toolbar).
const LIVE_VIEW_OPTIONS = {
  joystick: { label: 'Joystick', title: 'Joystick – verschieben (X/Y) und zoomen (+/−) oder PTZ (wenn verfügbar)' },
  clean: { label: 'UI ausblenden', title: 'UI ausblenden – freies Zoomen, Verschieben und Joystick' },
  fullscreen: { label: 'Vollbild', title: 'Vollbild – Kamera direkt im Vollbild ohne UI' },
  settings: { label: 'Einstellungen', title: 'Kamera-Einstellungen' },
};

function cameraId(cam) {
  return String(cam?.id ?? '');
}

function stateOf(cam) {
  return cam?.state || {};
}

function streamUrlFor(cam) {
  return cam?.urls?.stream_url || cam?.urls?.stream || `/api/v1/cameras/${encodeURIComponent(cam.id)}/stream.mjpg`;
}

function snapshotUrlFor(cam, width = 960, height = 540) {
  const base = cam?.urls?.snapshot_url || cam?.urls?.snapshot || `/api/v1/cameras/${encodeURIComponent(cam.id)}/snapshot.jpg`;
  const sep = base.includes('?') ? '&' : '?';
  return `${base}${sep}width=${width}&height=${height}&t=${Date.now()}`;
}

function statusBadges(cam, fallback = false) {
  const s = stateOf(cam);
  const badges = [];
  if (!cam.enabled) {
    badges.push('<span class="tile-badge offline">Deaktiviert</span>');
    return badges.join('');
  }
  if (s.online === false) {
    badges.push('<span class="tile-badge offline"><span class="status-dot offline"></span>Offline</span>');
  } else {
    badges.push(`<span class="tile-badge live"><span class="status-dot online"></span>${fallback ? 'Snapshot-Fallback' : 'Live'}</span>`);
  }
  if (cam.admin_only) badges.push(`<span class="tile-badge">${icon('lock')}Nur Admin</span>`);
  if (s.motion) badges.push(`<span class="tile-badge motion">${icon('activity')}Bewegung</span>`);
  if (s.recording) badges.push('<span class="tile-badge recording"><span class="status-dot recording"></span>Aufnahme</span>');
  if (s.paused) badges.push(`<span class="tile-badge paused">${icon('pause')}Erkennung pausiert</span>`);
  return badges.join('');
}

function metaHtml(cam) {
  const s = stateOf(cam);
  const parts = [];
  const typeLabel = TYPE_LABELS[cam.type] || cam.type || '';
  if (typeLabel) parts.push(typeLabel);
  if (cam.resolution) parts.push(cam.resolution);
  if (cam.framerate) parts.push(`${cam.framerate} fps`);
  if (s.last_motion_at) parts.push(`Bewegung ${fmtRelative(s.last_motion_at)}`);
  return parts.map((part) => `<span>${esc(part)}</span>`).join('<span aria-hidden="true">·</span>');
}

function tileActionsHtml(cam, isAdmin) {
  const s = stateOf(cam);
  const isDisabled = cam.enabled === false;
  const isOffline = !isDisabled && s.online === false;
  const buttons = [];
  if (isDisabled || isOffline) {
    if (isOffline) {
      buttons.push(`<button type="button" class="tile-action" data-tile-action="retry" title="Erneut verbinden" aria-label="Erneut verbinden">${icon('refresh')}</button>`);
    }
    if (isAdmin) {
      buttons.push(`<a class="tile-action" href="/cameras/${encodeURIComponent(cam.id)}/general" title="${LIVE_VIEW_OPTIONS.settings.title}" aria-label="Einstellungen von ${esc(cam.name || cam.id)}">${icon('settings')}</a>`);
    }
    return buttons.join('');
  }
  if (isAdmin) {
    buttons.push(`<button type="button" class="tile-action" data-tile-action="snapshot" title="Schnappschuss aufnehmen" aria-label="Schnappschuss aufnehmen">${icon('camera')}</button>`);
    if (s.paused) {
      buttons.push(`<button type="button" class="tile-action is-active" data-tile-action="resume" title="Bewegungserkennung fortsetzen" aria-label="Bewegungserkennung fortsetzen">${icon('play')}</button>`);
    } else {
      buttons.push(`<button type="button" class="tile-action" data-tile-action="pause" title="Bewegungserkennung pausieren" aria-label="Bewegungserkennung pausieren">${icon('pause')}</button>`);
    }
    for (const action of cam.actions?.buttons || []) {
      if (!action?.id) continue;
      const label = action.name || action.id;
      buttons.push(`<button type="button" class="tile-action" data-tile-action="custom:${esc(action.id)}" title="${esc(label)}" aria-label="Aktion: ${esc(label)}">${icon('zap')}</button>`);
    }
  }
  buttons.push(`<button type="button" class="tile-action" data-tile-action="joystick" title="${LIVE_VIEW_OPTIONS.joystick.title}" aria-label="${LIVE_VIEW_OPTIONS.joystick.title}">${icon('joystick')}</button>`);
  buttons.push(`<button type="button" class="tile-action" data-tile-action="clean" title="${LIVE_VIEW_OPTIONS.clean.title}" aria-label="${LIVE_VIEW_OPTIONS.clean.title}">${icon('eyeOff')}</button>`);
  buttons.push(`<button type="button" class="tile-action" data-tile-action="fullscreen" title="${LIVE_VIEW_OPTIONS.fullscreen.title}" aria-label="${LIVE_VIEW_OPTIONS.fullscreen.title}">${icon('maximize')}</button>`);
  if (isAdmin) {
    buttons.push(`<a class="tile-action" href="/cameras/${encodeURIComponent(cam.id)}/general" title="${LIVE_VIEW_OPTIONS.settings.title}" aria-label="Einstellungen von ${esc(cam.name || cam.id)}">${icon('settings')}</a>`);
  }
  return buttons.join('');
}

function placeholderHtml(iconName, title, text) {
  return `
    <div class="tile-placeholder-inner" style="display:flex;flex-direction:column;align-items:center;gap:8px">
      ${icon(iconName)}
      <span class="placeholder-title">${esc(title)}</span>
      ${text ? `<span class="placeholder-text">${esc(text)}</span>` : ''}
    </div>`;
}

/**
 * Create a live tile with MJPEG stream + snapshot fallback + reconnect backoff.
 */
function createLiveTile(cam, { isAdmin, single = false } = {}) {
  const node = el(`
    <article class="camera-tile${single ? ' is-single' : ''}" data-camera-id="${esc(cameraId(cam))}" aria-label="Live-Ansicht ${esc(cam.name || '')}">
      <div class="tile-media">
        <img class="tile-img" alt="Live-Bild ${esc(cam.name || '')}" decoding="async">
        <div class="tile-shade-top" aria-hidden="true"></div>
        <div class="tile-shade-bottom" aria-hidden="true"></div>
        <div class="tile-top">
          <div class="tile-title-wrap">
            <div class="tile-name">${icon('video')}<span class="truncate">${esc(cam.name || `Kamera ${cam.id}`)}</span></div>
            <div class="tile-badges" data-badges></div>
          </div>
        </div>
        <div class="tile-placeholder" data-placeholder hidden></div>
        <div class="tile-bottom">
          <div class="tile-meta" data-meta></div>
          <div class="tile-actions" data-actions></div>
        </div>
      </div>
    </article>`);

  const img = node.querySelector('.tile-img');
  const placeholder = node.querySelector('[data-placeholder]');
  const badgesEl = node.querySelector('[data-badges]');
  const metaEl = node.querySelector('[data-meta]');
  const actionsEl = node.querySelector('[data-actions]');

  let data = { ...cam };
  let state = { ...stateOf(cam) };
  let destroyed = false;
  let mode = 'stopped'; // stopped | stream | fallback
  let retryAttempt = 0;
  let retryTimer = null;
  let snapshotTimer = null;
  let snapshotRetry = null;
  let streamWatchdogTimer = null;
  let streamFrameLoaded = false;
  let blockedReason = null;

  const setBadges = () => {
    badgesEl.innerHTML = statusBadges(data, mode === 'fallback');
    node.classList.toggle('is-motion', Boolean(state.motion) && data.enabled !== false);
    node.classList.toggle('is-offline', data.enabled === false || state.online === false);
  };

  const refreshChrome = () => {
    metaEl.innerHTML = metaHtml(data);
    actionsEl.innerHTML = tileActionsHtml(data, isAdmin);
    setBadges();
  };

  const showPlaceholder = (iconName, title, text) => {
    placeholder.innerHTML = placeholderHtml(iconName, title, text);
    placeholder.hidden = false;
    img.classList.add('is-hidden');
    node.classList.add('is-offline');
  };

  const hidePlaceholder = () => {
    placeholder.hidden = true;
    img.classList.remove('is-hidden');
    node.classList.remove('is-offline');
  };

  function stopStreamWatchdog() {
    if (streamWatchdogTimer !== null) {
      clearInterval(streamWatchdogTimer);
      streamWatchdogTimer = null;
    }
  }

  function startStreamWatchdog() {
    stopStreamWatchdog();
    streamWatchdogTimer = setInterval(() => {
      if (destroyed || mode !== 'stream' || !streamFrameLoaded || document.hidden) return;
      // Chromium drops an MJPEG <img> to naturalWidth 0 on mid-stream disconnect without firing error.
      if (img.naturalWidth === 0 || img.naturalHeight === 0) {
        streamFrameLoaded = false;
        stopStreamWatchdog();
        onStreamError();
      }
    }, STREAM_WATCHDOG_INTERVAL_MS);
  }

  const clearTimers = () => {
    clearTimeout(retryTimer);
    clearInterval(snapshotTimer);
    snapshotRetry?.cancel();
    stopStreamWatchdog();
    retryTimer = null;
    snapshotTimer = null;
    snapshotRetry = null;
  };

  const stopVisuals = () => {
    clearTimers();
    mode = 'stopped';
    streamFrameLoaded = false;
    img.onload = null;
    img.onerror = null;
    img.removeAttribute('src');
    setBadges();
  };

  function snapshotTick() {
    if (destroyed || mode !== 'fallback' || snapshotRetry) return;
    if (document.hidden) return;
    snapshotRetry = loadImageWithRetry(img, () => snapshotUrlFor(data, 960, 540), {
      attempts: 4,
      baseDelayMs: 400,
      onLoad: () => {
        snapshotRetry = null;
        if (destroyed || mode !== 'fallback') return;
        hidePlaceholder();
        setBadges();
      },
      onError: () => {
        snapshotRetry = null;
        if (destroyed || mode !== 'fallback') return;
        showPlaceholder('wifiOff', 'Kein Bild verfügbar', state.last_error || 'Stream und Schnappschuss nicht erreichbar.');
      },
    });
  }

  function scheduleRetry() {
    clearTimeout(retryTimer);
    const delay = Math.min(15000, 1000 * (2 ** Math.min(Math.max(retryAttempt - 1, 0), 4)));
    retryTimer = setTimeout(() => {
      if (destroyed) return;
      if (!data.enabled || state.online === false) return;
      connectStream();
    }, delay);
  }

  function onStreamError() {
    if (destroyed || mode !== 'stream') return;
    streamFrameLoaded = false;
    stopStreamWatchdog();
    retryAttempt += 1;
    mode = 'fallback';
    setBadges();
    showPlaceholder('wifiOff', 'Stream nicht verfügbar', state.last_error || 'Versuche erneut – zeige Schnappschüsse.');
    snapshotTick();
    clearInterval(snapshotTimer);
    snapshotTimer = setInterval(snapshotTick, 2500);
    scheduleRetry();
  }

  function onStreamLoad() {
    if (destroyed || mode !== 'stream') return;
    streamFrameLoaded = true;
    retryAttempt = 0;
    hidePlaceholder();
    setBadges();
  }

  function connectStream() {
    if (destroyed) return;
    clearTimers();
    mode = 'stream';
    streamFrameLoaded = false;
    blockedReason = null;
    img.onload = onStreamLoad;
    img.onerror = onStreamError;
    hidePlaceholder();
    setBadges();
    const base = streamUrlFor(data);
    img.src = `${base}${base.includes('?') ? '&' : '?'}t=${Date.now()}`;
    startStreamWatchdog();
  }

  function applyBlockedState() {
    if (!data.enabled) {
      stopVisuals();
      blockedReason = 'disabled';
      setBadges();
      showPlaceholder('video', 'Kamera deaktiviert', 'Aktiviere die Kamera in den Einstellungen, um Live-Bilder zu sehen.');
      return true;
    }
    if (state.online === false) {
      stopVisuals();
      blockedReason = 'offline';
      setBadges();
      showPlaceholder('wifiOff', 'Kamera offline', state.last_error || 'Keine Verbindung zur Kamera.');
      return true;
    }
    return false;
  }

  refreshChrome();

  const controller = {
    node,
    id: cameraId(cam),
    getData: () => data,
    setState(nextState) {
      state = { ...state, ...(nextState || {}) };
    },
    update(nextCam) {
      if (destroyed) return;
      data = { ...nextCam };
      state = { ...stateOf(data) };
      refreshChrome();
      if (applyBlockedState()) return;
      if (mode === 'stopped') {
        retryAttempt = 0;
        connectStream();
      }
    },
    start() {
      if (destroyed) return;
      if (applyBlockedState()) return;
      connectStream();
    },
    destroy() {
      destroyed = true;
      clearTimers();
      img.onload = null;
      img.onerror = null;
      img.removeAttribute('src');
    },
  };

  return controller;
}

function configSignature(cam) {
  return JSON.stringify({
    name: cam.name,
    enabled: cam.enabled,
    admin_only: cam.admin_only,
    type: cam.type,
    resolution: cam.resolution,
    framerate: cam.framerate,
    actions: (cam.actions?.buttons || []).map((b) => [b.id, b.name]),
  });
}

function buildLiveGrid({ container, isAdmin, onAction, onRetry, onClean }) {
  const tiles = new Map();

  const api = {
    setCameras(list, { singleId = null } = {}) {
      const wanted = singleId !== null
        ? list.filter((cam) => cameraId(cam) === String(singleId))
        : list;
      const wantedIds = new Set(wanted.map(cameraId));
      for (const [id, entry] of tiles) {
        if (!wantedIds.has(id)) {
          entry.controller.destroy();
          entry.node.remove();
          tiles.delete(id);
        }
      }
      for (const cam of wanted) {
        const id = cameraId(cam);
        const sig = configSignature(cam);
        const existing = tiles.get(id);
        if (existing && existing.sig !== sig) {
          existing.controller.destroy();
          existing.node.remove();
          tiles.delete(id);
        }
        let entry = tiles.get(id);
        if (!entry) {
          const controller = createLiveTile(cam, { isAdmin, single: singleId !== null });
          entry = { controller, node: controller.node, sig, started: false };
          tiles.set(id, entry);
          container.appendChild(entry.node);
        } else {
          entry.controller.update(cam);
        }
      }
      // maintain DOM order and start new tiles
      for (const cam of wanted) {
        const id = cameraId(cam);
        const entry = tiles.get(id);
        if (!entry) continue;
        if (container.lastElementChild !== entry.node) container.appendChild(entry.node);
        if (!entry.started) {
          entry.started = true;
          entry.controller.start();
        }
      }
    },
    getTile(id) {
      return tiles.get(String(id)) || null;
    },
    destroy() {
      for (const entry of tiles.values()) entry.controller.destroy();
      tiles.clear();
    },
  };

  container.addEventListener('click', (event) => {
    const btn = event.target instanceof Element ? event.target.closest('[data-tile-action]') : null;
    if (!btn) return;
    const tileEl = btn.closest('[data-camera-id]');
    if (!tileEl) return;
    const id = tileEl.dataset.cameraId;
    const action = btn.dataset.tileAction;
    const entry = tiles.get(id);
    if (!entry) return;
    if (action === 'retry') {
      onRetry?.(entry.controller.getData(), btn, entry.controller);
      return;
    }
    if (action === 'clean') {
      onClean?.(entry.controller.getData());
      return;
    }
    if (action === 'joystick') {
      onClean?.(entry.controller.getData(), { showJoystick: true });
      return;
    }
    if (action === 'fullscreen') {
      onClean?.(entry.controller.getData(), { fullscreen: true });
      return;
    }
    onAction(entry.controller.getData(), action, btn, entry.controller);
  });

  return api;
}

const ACTION_SUCCESS_TEXT = {
  snapshot: 'Schnappschuss aufgenommen.',
  pause: 'Bewegungserkennung pausiert.',
  resume: 'Bewegungserkennung fortgesetzt.',
};

async function runCameraAction(cam, action, buttonEl, tileController) {
  const isCustom = action.startsWith('custom:');
  const actionId = isCustom ? action.slice('custom:'.length) : action;
  const isTileBtn = buttonEl?.classList.contains('tile-action');
  if (isTileBtn) {
    buttonEl.classList.add('is-busy');
    buttonEl.disabled = true;
  } else if (buttonEl) {
    buttonEl.classList.add('is-loading');
    buttonEl.disabled = true;
  }
  try {
    const result = await api(`/cameras/${encodeURIComponent(cameraId(cam))}/actions/${encodeURIComponent(actionId)}`, { method: 'POST' });
    const message = result?.message || ACTION_SUCCESS_TEXT[actionId] || 'Aktion ausgeführt.';
    toastSuccess(message);
    if (actionId === 'pause') tileController?.setState({ paused: true });
    else if (actionId === 'resume') tileController?.setState({ paused: false });
  } catch (err) {
    toastError(err?.message || 'Aktion fehlgeschlagen.');
  } finally {
    if (isTileBtn) {
      buttonEl.classList.remove('is-busy');
      buttonEl.disabled = false;
    } else if (buttonEl) {
      buttonEl.classList.remove('is-loading');
      buttonEl.disabled = false;
    }
  }
}

function liveToolbarHtml() {
  const cols = store.state.columns;
  const fit = store.state.fit;
  return `
    <div class="live-toolbar">
      <div class="toolbar-group">
        <span class="toolbar-label">Raster</span>
        <div class="segmented" role="group" aria-label="Spaltenanzahl der Live-Ansicht">
          ${[1, 2, 3, 4].map((n) => `<button type="button" data-cols="${n}" aria-pressed="${cols === n}" aria-label="${n} Spalte${n === 1 ? '' : 'n'}">${n}</button>`).join('')}
        </div>
        <span class="toolbar-label" style="margin-left:6px">Bild</span>
        <div class="segmented" role="group" aria-label="Bildanpassung">
          <button type="button" data-fit="contain" aria-pressed="${fit === 'contain'}">Einpassen</button>
          <button type="button" data-fit="cover" aria-pressed="${fit === 'cover'}">Füllen</button>
        </div>
      </div>
      <div class="toolbar-group">
        <span class="text-xs muted" data-live-status aria-live="polite">Aktualisiere …</span>
        <button type="button" class="btn btn-sm" data-action="clean-view" title="${LIVE_VIEW_OPTIONS.clean.title}">${icon('eyeOff')}<span>${LIVE_VIEW_OPTIONS.clean.label}</span></button>
      </div>
    </div>`;
}

export async function render(ctx) {
  const singleId = ctx.route.name === 'live-single' ? ctx.params.id : null;
  const isAdmin = ctx.isAdmin;
  const signal = ctx.signal;

  const headerHtml = (title, subtitle) => `
    <div class="page-header">
      <div class="page-heading">
        <h1 class="page-title">${esc(title)}</h1>
        <p class="page-subtitle">${esc(subtitle)}</p>
      </div>
      <div class="page-actions" data-widget-slot></div>
    </div>`;

  let node;
  if (singleId === null) {
    node = el(`
      <div>
        ${headerHtml('Live-Ansicht', 'Kameras in Echtzeit – Bewegung, Aufnahmen und Systemstatus auf einen Blick.')}
        <div data-live-toolbar></div>
        <div data-live-content>
          <div class="skeleton skeleton-card" style="height:260px"></div>
        </div>
      </div>`);
  } else {
    node = el(`
      <div>
        ${headerHtml('Live-Ansicht', 'Einzelkamera in Echtzeit mit allen Aktionen.')}
        <div data-live-content>
          <div class="skeleton skeleton-card" style="height:320px"></div>
        </div>
      </div>`);
  }

  const widget = createSystemWidget({ intervalMs: 2000 });
  node.querySelector('[data-widget-slot]')?.appendChild(widget.node);

  let cleanupFns = [() => widget.destroy()];
  let gridApi = null;
  let voiceControl = null;
  let cameras = [];
  let pollTimer = null;
  let destroyed = false;

  function openCleanForCam(cam, { showJoystick = false, fullscreen = false } = {}) {
    if (!cam || cam.id === undefined || cam.id === null) return;
    const s = stateOf(cam);
    let reason = '';
    if (!cam.enabled) reason = 'Die Kamera ist deaktiviert.';
    else if (s.online === false) reason = s.last_error || 'Die Kamera ist offline.';
    openCleanStage({
      camera: cam,
      streamUrl: streamUrlFor(cam),
      snapshotUrl: cam?.urls?.snapshot_url || cam?.urls?.snapshot || `/api/v1/cameras/${encodeURIComponent(cam.id)}/snapshot.jpg`,
      unavailableReason: reason,
      showJoystick,
      fullscreen,
    });
  }

  const onAction = async (cam, action, btn, tileCtrl) => {
    await runCameraAction(cam, action, btn, tileCtrl);
    await refresh(true);
  };

  const onRetry = async (cam, btn) => {
    if (btn) {
      btn.disabled = true;
      btn.classList.add('is-busy');
    }
    try {
      await refresh(true);
    } finally {
      if (btn?.isConnected) {
        btn.disabled = false;
        btn.classList.remove('is-busy');
      }
    }
  };

  async function refresh(silent = false) {
    try {
      const data = await api('/cameras', { signal });
      if (destroyed) return;
      const list = Array.isArray(data) ? data : (data?.cameras || []);
      cameras = list;
      updateView();
      const statusEl = node.querySelector('[data-live-status]');
      if (statusEl) statusEl.textContent = `Aktualisiert ${fmtRelative(new Date())}`;
    } catch (err) {
      if (destroyed || err?.name === 'AbortError') return;
      const statusEl = node.querySelector('[data-live-status]');
      if (statusEl) statusEl.textContent = 'Aktualisierung fehlgeschlagen – versuche erneut …';
      if (!silent && !cameras.length) throw err;
    }
  }

  function updateView() {
    const content = node.querySelector('[data-live-content]');
    if (!content) return;
    if (singleId === null) {
      if (!cameras.length) {
        gridApi?.destroy();
        gridApi = null;
        content.innerHTML = emptyStateHtml({
          iconName: 'video',
          title: 'Noch keine Kameras eingerichtet',
          text: isAdmin
            ? 'Füge deine erste Kamera hinzu, um Live-Bilder, Bewegungserkennung und Aufnahmen zu nutzen.'
            : 'Es sind noch keine Kameras freigegeben. Bitte wende dich an einen Administrator.',
          actionHtml: isAdmin ? `<a class="btn btn-primary" href="/cameras">${icon('plus')}<span>Kameras einrichten</span></a>` : '',
        });
        return;
      }
      if (!gridApi || !content.querySelector('.camera-grid')) {
        content.innerHTML = `<div class="camera-grid" data-cols="${store.state.columns}" data-fit="${store.state.fit}"></div>`;
        const gridEl = content.querySelector('.camera-grid');
        gridApi = buildLiveGrid({ container: gridEl, isAdmin, onAction, onRetry, onClean: openCleanForCam });
      }
      const gridEl = content.querySelector('.camera-grid');
      if (gridEl) {
        gridEl.dataset.cols = String(store.state.columns);
        gridEl.dataset.fit = store.state.fit;
      }
      gridApi.setCameras(cameras);
    } else {
      const cam = cameras.find((c) => cameraId(c) === String(singleId));
      if (!cam) {
        gridApi?.destroy();
        gridApi = null;
        content.innerHTML = emptyStateHtml({
          iconName: 'camera',
          title: 'Kamera nicht gefunden',
          text: 'Die Kamera existiert nicht oder ist für dein Konto nicht freigegeben.',
          actionHtml: `<a class="btn btn-primary" href="/live">${icon('arrowLeft')}<span>Zur Live-Übersicht</span></a>`,
        });
        return;
      }
      if (!gridApi || !content.querySelector('.single-layout')) {
        content.innerHTML = `
          <div class="single-layout">
            <div class="single-stage" data-single-stage></div>
            <aside class="single-side">
              <section class="card voice-card" data-voice-card hidden>
                <div class="card-header"><h2 class="card-title">${icon('mic')}<span>Sprache</span></h2></div>
                <div class="card-body" data-voice-slot></div>
              </section>
              <section class="card">
                <div class="card-header"><h2 class="card-title">${icon('sliders')}<span>Aktionen</span></h2></div>
                <div class="card-body" data-single-dock></div>
              </section>
              <section class="card">
                <div class="card-header"><h2 class="card-title">${icon('info')}<span>Kamera-Status</span></h2></div>
                <div class="card-body" data-single-info></div>
              </section>
              <section class="card">
                <div class="card-header"><h2 class="card-title">${icon('zap')}<span>Letzte Ereignisse</span></h2><a class="text-xs" href="/automations">Alle anzeigen</a></div>
                <div class="card-body" data-single-events><div class="text-xs muted">Lade Ereignisse …</div></div>
              </section>
            </aside>
          </div>`;
        const stage = content.querySelector('[data-single-stage]');
        gridApi = buildLiveGrid({ container: stage, isAdmin, onAction, onRetry, onClean: openCleanForCam });
        bindSingleDock(content, () => cameras.find((c) => cameraId(c) === String(singleId)));
        loadSingleEvents(content);
      }
      gridApi.setCameras(cameras, { singleId });
      updateSingleSide(content, cam, isAdmin);
    }
  }

  function updateVoiceCard(content, cam, admin) {
    const card = content.querySelector('[data-voice-card]');
    const slot = content.querySelector('[data-voice-slot]');
    if (!card || !slot) return;
    const hasVoice = Boolean(admin && cam?.state?.voice && typeof cam.state.voice === 'object');
    if (!hasVoice) {
      card.hidden = true;
      return;
    }
    if (!voiceControl) {
      voiceControl = createVoiceControl({
        camera: cam,
        variant: 'card',
        isAdmin: admin,
        csrfToken: store.state.csrfToken,
      });
      slot.appendChild(voiceControl.element);
    }
    card.hidden = false;
    voiceControl.update(cam);
  }

  function updateSingleSide(content, cam, admin) {
    updateVoiceCard(content, cam, admin);
    const dock = content.querySelector('[data-single-dock]');
    const info = content.querySelector('[data-single-info]');
    if (!dock || !info) return;
    const s = stateOf(cam);
    const buttons = [];
    if (admin) {
      buttons.push(`<button type="button" class="btn btn-primary" data-single-action="snapshot">${icon('camera')}<span>Schnappschuss</span></button>`);
      if (s.paused) buttons.push(`<button type="button" class="btn" data-single-action="resume">${icon('play')}<span>Erkennung fortsetzen</span></button>`);
      else buttons.push(`<button type="button" class="btn" data-single-action="pause">${icon('pause')}<span>Erkennung pausieren</span></button>`);
      for (const action of cam.actions?.buttons || []) {
        if (!action?.id) continue;
        buttons.push(`<button type="button" class="btn" data-single-action="custom:${esc(action.id)}">${icon('zap')}<span>${esc(action.name || action.id)}</span></button>`);
      }
    }
    buttons.push(`<button type="button" class="btn" data-single-action="joystick" title="${LIVE_VIEW_OPTIONS.joystick.title}">${icon('joystick')}<span>${LIVE_VIEW_OPTIONS.joystick.label}</span></button>`);
    buttons.push(`<button type="button" class="btn" data-single-action="clean-view" title="${LIVE_VIEW_OPTIONS.clean.title}">${icon('eyeOff')}<span>${LIVE_VIEW_OPTIONS.clean.label}</span></button>`);
    buttons.push(`<button type="button" class="btn" data-single-action="fullscreen" title="${LIVE_VIEW_OPTIONS.fullscreen.title}">${icon('maximize')}<span>${LIVE_VIEW_OPTIONS.fullscreen.label}</span></button>`);
    if (admin) {
      buttons.push(`<a class="btn" href="/cameras/${encodeURIComponent(cam.id)}/general" title="${LIVE_VIEW_OPTIONS.settings.title}">${icon('settings')}<span>${LIVE_VIEW_OPTIONS.settings.label}</span></a>`);
    }
    buttons.push(`<a class="btn btn-ghost" href="/live">${icon('grid')}<span>Zur Übersicht</span></a>`);
    const sig = JSON.stringify(buttons);
    if (dock.dataset.sig !== sig) {
      dock.dataset.sig = sig;
      dock.innerHTML = `<div class="dock-grid">${buttons.join('')}</div>${admin ? '' : '<p class="field-hint" style="margin-top:10px">Nur-Lese-Zugriff: Aktionen sind Administratoren vorbehalten.</p>'}`;
    }

    const statusLabel = !cam.enabled ? 'Deaktiviert' : (s.online === false ? 'Offline' : 'Online');
    const statusClass = !cam.enabled ? 'badge-muted' : (s.online === false ? 'badge-danger' : 'badge-success');
    info.innerHTML = `
      <dl class="info-list">
        <div class="info-row"><dt>Status</dt><dd><span class="badge ${statusClass}">${esc(statusLabel)}</span></dd></div>
        <div class="info-row"><dt>Typ</dt><dd>${esc(TYPE_LABELS[cam.type] || cam.type || '–')}</dd></div>
        <div class="info-row"><dt>Auflösung</dt><dd>${esc(cam.resolution || '–')}${cam.framerate ? ` · ${esc(String(cam.framerate))} fps` : ''}</dd></div>
        <div class="info-row"><dt>Bewegung</dt><dd>${s.motion ? '<span class="badge badge-motion">Erkannt</span>' : '<span class="muted">Ruhig</span>'}${s.paused ? ' <span class="badge badge-muted">Pausiert</span>' : ''}</dd></div>
        <div class="info-row"><dt>Aufnahme</dt><dd>${s.recording ? '<span class="badge badge-danger">Aktiv</span>' : '<span class="muted">Inaktiv</span>'}</dd></div>
        <div class="info-row"><dt>Letzte Bewegung</dt><dd>${s.last_motion_at ? esc(fmtRelative(s.last_motion_at)) : '–'}</dd></div>
        ${cam.admin_only ? '<div class="info-row"><dt>Sichtbarkeit</dt><dd><span class="badge badge-accent">Nur Admin</span></dd></div>' : ''}
        ${s.last_error ? `<div class="info-row"><dt>Letzter Fehler</dt><dd style="color:var(--danger)">${esc(s.last_error)}</dd></div>` : ''}
      </dl>`;
  }

  function bindSingleDock(content, getCam) {
    const dock = content.querySelector('[data-single-dock]');
    if (!dock || dock.dataset.bound) return;
    dock.dataset.bound = '1';
    dock.addEventListener('click', async (event) => {
      const btn = event.target instanceof Element ? event.target.closest('[data-single-action]') : null;
      if (!btn) return;
      const cam = getCam();
      if (!cam) return;
      const action = btn.dataset.singleAction;
      if (action === 'clean-view') {
        openCleanForCam(cam);
        return;
      }
      if (action === 'joystick') {
        openCleanForCam(cam, { showJoystick: true });
        return;
      }
      if (action === 'fullscreen') {
        openCleanForCam(cam, { fullscreen: true });
        return;
      }
      const tileEntry = gridApi?.getTile(cam.id);
      await runCameraAction(cam, action, btn, tileEntry?.controller);
      await refresh(true);
    });
  }

  async function loadSingleEvents(content) {
    const target = content.querySelector('[data-single-events]');
    if (!target) return;
    try {
      const data = await api(`/cameras/${encodeURIComponent(singleId)}/events`, { query: { limit: 5 }, signal });
      if (destroyed || !target.isConnected) return;
      const events = data?.events || [];
      if (!events.length) {
        target.innerHTML = '<div class="text-xs muted">Noch keine Ereignisse aufgezeichnet.</div>';
        return;
      }
      target.innerHTML = `<div class="stack-2">${events.map((ev) => `
        <div class="flex" style="align-items:flex-start;gap:8px">
          <span class="status-dot ${ev.type === 'motion' ? 'motion' : 'online'}" style="margin-top:6px"></span>
          <div class="grow">
            <div class="text-sm" style="font-weight:550">${esc(eventLabel(ev.type))}</div>
            <div class="text-xs muted">${esc(fmtDT(ev.started_at))}${ev.ended_at ? ` – ${esc(fmtRelative(ev.ended_at))}` : ''}</div>
            ${ev.picture_path ? `<a class="text-xs" href="/api/v1/media/file?path=${encodeURIComponent(ev.picture_path)}" target="_blank" rel="noopener">Bild öffnen</a>` : ''}
            ${ev.movie_path ? ` <a class="text-xs" href="/api/v1/media/file?path=${encodeURIComponent(ev.movie_path)}" target="_blank" rel="noopener">Video öffnen</a>` : ''}
          </div>
        </div>`).join('')}</div>`;
    } catch {
      if (target.isConnected) target.innerHTML = '<div class="text-xs muted">Ereignisse konnten nicht geladen werden.</div>';
    }
  }

  function eventLabel(type) {
    const labels = { motion: 'Bewegung erkannt', snapshot: 'Schnappschuss aufgenommen', movie: 'Video aufgenommen', action: 'Aktion ausgeführt' };
    return labels[type] || type || 'Ereignis';
  }

  // Initial load
  if (singleId === null) {
    node.querySelector('[data-live-toolbar]').innerHTML = liveToolbarHtml();
  }

  try {
    const data = await api('/cameras', { signal });
    cameras = Array.isArray(data) ? data : (data?.cameras || []);
  } catch (err) {
    widget.destroy();
    throw err;
  }
  if (signal?.aborted) {
    widget.destroy();
    return { node: el('<div></div>') };
  }

  // Wire toolbar controls (grid mode)
  if (singleId === null) {
    const toolbar = node.querySelector('[data-live-toolbar]');
    toolbar.addEventListener('click', (event) => {
      const cleanBtn = event.target instanceof Element ? event.target.closest('[data-action="clean-view"]') : null;
      if (cleanBtn) {
        const cam = cameras.find((c) => c.enabled && stateOf(c).online !== false) || cameras[0];
        if (cam) openCleanForCam(cam);
        return;
      }
      const colBtn = event.target instanceof Element ? event.target.closest('[data-cols]') : null;
      if (colBtn) {
        const cols = Number(colBtn.dataset.cols);
        store.setColumns(cols);
        toolbar.querySelectorAll('[data-cols]').forEach((b) => b.setAttribute('aria-pressed', String(Number(b.dataset.cols) === cols)));
        const gridEl = node.querySelector('.camera-grid');
        if (gridEl) gridEl.dataset.cols = String(cols);
        return;
      }
      const fitBtn = event.target instanceof Element ? event.target.closest('[data-fit]') : null;
      if (fitBtn) {
        const fit = fitBtn.dataset.fit;
        store.setFit(fit);
        toolbar.querySelectorAll('[data-fit]').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.fit === fit)));
        const gridEl = node.querySelector('.camera-grid');
        if (gridEl) gridEl.dataset.fit = fit;
      }
    });
  }

  updateView();
  const statusEl = node.querySelector('[data-live-status]');
  if (statusEl) statusEl.textContent = `Aktualisiert ${fmtRelative(new Date())}`;

  pollTimer = setInterval(() => {
    if (!document.hidden) refresh(true);
  }, 4000);
  const onVisibility = () => { if (!document.hidden) refresh(true); };
  document.addEventListener('visibilitychange', onVisibility);
  cleanupFns.push(() => clearInterval(pollTimer));
  cleanupFns.push(() => document.removeEventListener('visibilitychange', onVisibility));
  cleanupFns.push(() => gridApi?.destroy());
  cleanupFns.push(() => { voiceControl?.destroy(); voiceControl = null; });

  return {
    node,
    title: singleId !== null ? 'Live-Ansicht' : 'Live',
    context: {
      section: 'Live',
      detail: singleId !== null
        ? (cameras.find((c) => cameraId(c) === String(singleId))?.name || `Kamera ${singleId}`)
        : `${cameras.length} Kamera${cameras.length === 1 ? '' : 's'}`,
    },
    cleanup() {
      destroyed = true;
      for (const fn of cleanupFns) {
        try { fn(); } catch { /* ignore */ }
      }
    },
  };
}
