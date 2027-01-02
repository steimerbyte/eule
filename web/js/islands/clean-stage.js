// Clean/zen view: full-viewport black stage with the camera image only, free zoom/pan,
// snapshot fallback, an auto-fading restore HUD and an optional virtual/PTZ joystick panel.
// The analog stick only pans (view-steering); zooming stays on HUD/panel buttons, wheel,
// pinch, double-click and keys. Esc/F restores the normal UI; H locks/reveals the chrome;
// V toggles native fullscreen on the stage.
import { el, esc, loadImageWithRetry } from '../dom.js';
import { icon } from '../icons.js';
import { isAdmin as isAdminRole, store } from '../store.js';
import { createJoystickPanel } from './ptz-joystick.js';
import { createVoiceControl } from './voice-ptt.js';

const MIN_SCALE = 1;
const MAX_SCALE = 8;
const ZOOM_STEP = 1.25;
const TOGGLE_SCALE = 2.5;
const HUD_IDLE_MS = 2800;
const TAP_MAX_MS = 350;
const TAP_MOVE_PX = 8;
const DOUBLE_TAP_MS = 340;
const DOUBLE_TAP_DIST_PX = 44;
const VIRTUAL_PAN_SPEED = 480;
const MAX_INERTIA_SPEED = 4;
const STREAM_WATCHDOG_INTERVAL_MS = 1000;

let activeClose = null;

function clamp(value, min, max) {
  return Math.max(min, Math.min(max, value));
}

/**
 * openCleanStage({ camera, streamUrl, snapshotUrl, unavailableReason, onExit, showJoystick, fullscreen })
 * Returns { close } and closes any previously open clean stage.
 * fullscreen=true requests native fullscreen on the stage synchronously (same click gesture)
 * and auto-closes the stage when native fullscreen ends; a rejected request keeps the stage
 * open windowed.
 */
export function openCleanStage({
  camera,
  streamUrl = '',
  snapshotUrl = '',
  unavailableReason = '',
  onExit = null,
  showJoystick = false,
  fullscreen = false,
} = {}) {
  if (typeof activeClose === 'function') activeClose();

  const camName = camera?.name || `Kamera ${camera?.id ?? ''}`.trim();
  const admin = isAdminRole();
  const opener = document.activeElement;
  const appRoot = document.getElementById('app');
  const prevAriaHidden = appRoot?.getAttribute('aria-hidden') ?? null;
  const compactTouch = window.matchMedia('(max-width: 720px), (pointer: coarse)').matches;
  const tipText = compactTouch
    ? 'Ziehen verschiebt · Pinch/Doppeltipp zoomt · Tippen → UI · H UI · J Joystick · V Vollbild'
    : 'Mausrad/Pinch zoomt · Ziehen verschiebt · Doppelklick 100 %/250 % · H UI · J Joystick · V Vollbild · Esc/F beendet';
  const suppressedPortals = [];

  let destroyed = false;
  let joystick = null;
  let voiceDock = null;
  let voiceControl = null;
  let scale = 1;
  let tx = 0;
  let ty = 0;
  let animTimer = null;
  let hudTimer = null;
  let snapshotTimer = null;
  let snapshotRetry = null;
  let streamWatchdogTimer = null;
  let streamFrameLoaded = false;
  let sourceMode = 'stream';
  let lastHudShow = 0;
  let lastPointerType = 'mouse';
  let lastTap = { time: 0, x: 0, y: 0 };
  let uiLocked = false;
  let directOpenFullscreen = Boolean(fullscreen);
  let closeOnFullscreenExit = false;
  let inertiaRaf = null;
  const pointers = new Map();
  let drag = null;
  let pinch = null;

  const overlay = el(`
    <div class="clean-stage" role="dialog" aria-modal="true" aria-label="Kamera ${esc(camName)} – freie Ansicht" tabindex="-1" data-clean-stage data-clean-source="stream" data-scale="1" data-tx="0" data-ty="0" data-ui-locked="false" data-clean-fullscreen="false" data-joystick-mode="virtual" data-ptz-protocol="">
      <div class="clean-viewport" data-clean-viewport>
        <img class="clean-img is-hidden" alt="Live-Bild ${esc(camName)}" decoding="async" draggable="false">
        <div class="clean-placeholder" data-clean-placeholder hidden></div>
      </div>
      <div class="clean-hud is-faded" data-clean-hud role="toolbar" aria-label="Ansicht steuern">
        <button type="button" class="clean-hud-btn" data-clean-zoom-out aria-label="Verkleinern" title="Verkleinern (−)">${icon('minus')}</button>
        <button type="button" class="clean-zoom-readout" data-clean-reset title="Zoom zurücksetzen (0)" aria-label="Zoom zurücksetzen">100 %</button>
        <button type="button" class="clean-hud-btn" data-clean-zoom-in aria-label="Vergrößern" title="Vergrößern (+)">${icon('plus')}</button>
        <span class="clean-hud-sep" aria-hidden="true"></span>
        <button type="button" class="clean-hud-btn" data-clean-joystick-toggle aria-label="Joystick anzeigen (J)" title="Joystick anzeigen (J)" aria-pressed="false">${icon('joystick')}<span class="clean-hud-label">Joystick</span></button>
        <button type="button" class="clean-hud-btn" data-clean-ui-toggle aria-label="UI ausblenden (H)" title="UI ausblenden (H)" aria-pressed="false">${icon('eyeOff')}<span class="clean-hud-label">UI ausblenden</span></button>
        <button type="button" class="clean-hud-btn" data-clean-fullscreen aria-label="Vollbild (V)" title="Vollbild (V)" aria-pressed="false">${icon('maximize')}<span class="clean-hud-label">Vollbild</span></button>
        <span class="clean-hud-sep" aria-hidden="true"></span>
        <button type="button" class="clean-hud-btn clean-exit" data-clean-exit title="${compactTouch ? 'Ansicht beenden' : 'Ansicht beenden – UI einblenden (Esc / F)'}" aria-label="Ansicht beenden">${icon('x')}<span class="clean-hud-label">Beenden</span></button>
      </div>
      <div class="clean-tip is-faded" data-clean-tip aria-hidden="true">${esc(tipText)}</div>
    </div>`);

  const viewport = overlay.querySelector('[data-clean-viewport]');
  const img = overlay.querySelector('.clean-img');
  const placeholder = overlay.querySelector('[data-clean-placeholder]');
  const hud = overlay.querySelector('[data-clean-hud]');
  const tip = overlay.querySelector('[data-clean-tip]');
  const zoomReadout = overlay.querySelector('[data-clean-reset]');
  const joystickToggle = overlay.querySelector('[data-clean-joystick-toggle]');
  const uiToggle = overlay.querySelector('[data-clean-ui-toggle]');
  const fullscreenToggle = overlay.querySelector('[data-clean-hud] [data-clean-fullscreen]');

  // ---------- image source (MJPEG stream -> snapshot fallback -> placeholder) ----------
  function snapshotDimensions() {
    const raw = camera?.resolution || camera?.streaming?.resolution || '';
    const match = /^(\d{2,5})\s*[xX×]\s*(\d{2,5})$/.exec(String(raw).trim());
    if (match) return { width: Number(match[1]), height: Number(match[2]) };
    const width = Number(camera?.width ?? camera?.snapshot_width);
    const height = Number(camera?.height ?? camera?.snapshot_height);
    if (Number.isInteger(width) && width > 0 && Number.isInteger(height) && height > 0) return { width, height };
    return null;
  }
  const snapshotSize = snapshotDimensions();

  function snapshotSrc() {
    if (!snapshotUrl) return '';
    const url = new URL(snapshotUrl, window.location.origin);
    if (snapshotSize) {
      url.searchParams.set('width', String(snapshotSize.width));
      url.searchParams.set('height', String(snapshotSize.height));
    }
    url.searchParams.set('t', String(Date.now()));
    return url.origin === window.location.origin ? `${url.pathname}${url.search}${url.hash}` : url.href;
  }

  function stopStreamWatchdog() {
    if (streamWatchdogTimer !== null) {
      clearInterval(streamWatchdogTimer);
      streamWatchdogTimer = null;
    }
  }

  function startStreamWatchdog() {
    stopStreamWatchdog();
    streamWatchdogTimer = setInterval(() => {
      if (destroyed || sourceMode !== 'stream' || !streamFrameLoaded || document.hidden) return;
      // Chromium drops an MJPEG <img> to naturalWidth 0 on mid-stream disconnect without firing error.
      if (img.naturalWidth === 0 || img.naturalHeight === 0) enterSnapshotMode();
    }, STREAM_WATCHDOG_INTERVAL_MS);
  }

  function showUnavailable() {
    stopStreamWatchdog();
    clearInterval(snapshotTimer);
    snapshotTimer = null;
    snapshotRetry?.cancel();
    snapshotRetry = null;
    img.classList.add('is-hidden');
    overlay.dataset.cleanSource = 'unavailable';
    placeholder.hidden = false;
    const reason = unavailableReason || 'Stream und Snapshot-Fallback sind derzeit nicht erreichbar.';
    placeholder.innerHTML = `
      <div class="clean-placeholder-icon" aria-hidden="true">${icon('video')}</div>
      <div class="clean-placeholder-title">Kein Kamerabild verfügbar</div>
      <div class="clean-placeholder-text">${esc(reason)}</div>`;
  }

  function loadSnapshot() {
    if (destroyed || !snapshotUrl || sourceMode !== 'snapshot') return;
    snapshotRetry?.cancel();
    snapshotRetry = loadImageWithRetry(img, snapshotSrc, {
      attempts: camera?.enabled === false ? 1 : 4,
      baseDelayMs: 400,
      onLoad: () => {
        snapshotRetry = null;
        if (destroyed) return;
        img.classList.remove('is-hidden');
        placeholder.hidden = true;
      },
      onError: () => {
        snapshotRetry = null;
        if (destroyed) return;
        showUnavailable();
      },
    });
  }

  function enterSnapshotMode() {
    stopStreamWatchdog();
    streamFrameLoaded = false;
    if (!snapshotUrl || sourceMode === 'snapshot') {
      showUnavailable();
      return;
    }
    sourceMode = 'snapshot';
    overlay.dataset.cleanSource = 'snapshot';
    img.classList.add('is-hidden');
    placeholder.hidden = true;
    clearInterval(snapshotTimer);
    loadSnapshot();
    snapshotTimer = setInterval(() => {
      if (!destroyed && sourceMode === 'snapshot' && !snapshotRetry) loadSnapshot();
    }, 2000);
  }

  img.addEventListener('load', () => {
    if (destroyed) return;
    if (sourceMode === 'stream') streamFrameLoaded = true;
    img.classList.remove('is-hidden');
    placeholder.hidden = true;
    if (scale > 1.001) {
      clampPan();
      applyTransform(false);
    }
  });
  img.addEventListener('error', () => {
    if (destroyed) return;
    if (sourceMode === 'stream') enterSnapshotMode();
    else if (!snapshotRetry) showUnavailable();
  });

  if (streamUrl) {
    sourceMode = 'stream';
    streamFrameLoaded = false;
    overlay.dataset.cleanSource = 'stream';
    const sep = streamUrl.includes('?') ? '&' : '?';
    img.src = `${streamUrl}${sep}t=${Date.now()}`;
    startStreamWatchdog();
  } else {
    enterSnapshotMode();
  }

  // ---------- transform / zoom / pan ----------
  function stopInertia() {
    if (inertiaRaf !== null) {
      cancelAnimationFrame(inertiaRaf);
      inertiaRaf = null;
    }
  }

  function clampPan() {
    if (scale <= 1.0001) {
      scale = 1;
      tx = 0;
      ty = 0;
      return;
    }
    const vw = viewport.clientWidth || window.innerWidth;
    const vh = viewport.clientHeight || window.innerHeight;
    const nw = img.naturalWidth || vw;
    const nh = img.naturalHeight || vh;
    const fit = Math.min(vw / nw, vh / nh);
    const contentW = nw * fit * scale;
    const contentH = nh * fit * scale;
    const maxX = Math.max(0, (contentW - vw) / 2);
    const maxY = Math.max(0, (contentH - vh) / 2);
    tx = clamp(tx, -maxX, maxX);
    ty = clamp(ty, -maxY, maxY);
  }

  function applyTransform(animate = false) {
    if (animate) {
      img.classList.add('is-animating');
      clearTimeout(animTimer);
      animTimer = setTimeout(() => {
        animTimer = null;
        if (!destroyed) img.classList.remove('is-animating');
      }, 200);
    } else {
      clearTimeout(animTimer);
      animTimer = null;
      img.classList.remove('is-animating');
    }
    img.style.transform = `translate3d(${tx.toFixed(2)}px, ${ty.toFixed(2)}px, 0) scale(${scale.toFixed(4)})`;
    const pct = Math.round(scale * 100);
    zoomReadout.textContent = `${pct} %`;
    zoomReadout.setAttribute('aria-label', `Zoom ${pct} Prozent – zurücksetzen`);
    overlay.dataset.scale = scale.toFixed(4);
    overlay.dataset.tx = tx.toFixed(2);
    overlay.dataset.ty = ty.toFixed(2);
    viewport.classList.toggle('is-zoomed', scale > 1.001);
    joystick?.refreshView();
  }

  function viewportCenter() {
    const rect = viewport.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  }

  function zoomAt(targetScale, clientX, clientY, animate = false) {
    stopInertia();
    const next = clamp(targetScale, MIN_SCALE, MAX_SCALE);
    const rect = viewport.getBoundingClientRect();
    const cx = clientX - (rect.left + rect.width / 2);
    const cy = clientY - (rect.top + rect.height / 2);
    const factor = next / scale;
    tx = cx - (cx - tx) * factor;
    ty = cy - (cy - ty) * factor;
    scale = next;
    clampPan();
    applyTransform(animate);
  }

  function resetZoom(animate = true) {
    stopInertia();
    scale = 1;
    tx = 0;
    ty = 0;
    applyTransform(animate);
  }

  function toggleZoomAt(clientX, clientY) {
    if (scale > 1.01) resetZoom(true);
    else zoomAt(TOGGLE_SCALE, clientX, clientY, true);
  }

  function panBy(dx, dy) {
    if (scale <= 1.001) return;
    stopInertia();
    tx += dx;
    ty += dy;
    clampPan();
    applyTransform(true);
  }

  function zoomStep(factor) {
    const center = viewportCenter();
    zoomAt(scale * factor, center.x, center.y, true);
  }

  function virtualDrive(x, y, dt) {
    if (destroyed) return;
    const step = clamp(dt, 0, 0.05);
    if (step <= 0 || scale <= 1.001) return;
    stopInertia();
    if (animTimer) {
      clearTimeout(animTimer);
      animTimer = null;
    }
    img.classList.remove('is-animating');
    let changed = false;
    // View-steering: stick right pans the view right (content moves left);
    // stick up (y > 0) pans the view up (content moves down).
    if (Math.abs(x) > 0.0001) {
      tx -= x * VIRTUAL_PAN_SPEED * step;
      changed = true;
    }
    if (Math.abs(y) > 0.0001) {
      ty += y * VIRTUAL_PAN_SPEED * step;
      changed = true;
    }
    if (!changed) return;
    clampPan();
    applyTransform(false);
  }

  function applyInertiaFrame(state, frameNow) {
    if (destroyed) {
      inertiaRaf = null;
      return;
    }
    const frameDt = Math.min(50, Math.max(0, frameNow - state.lastFrame));
    state.lastFrame = frameNow;
    if (frameDt > 0) {
      tx += state.vx * frameDt;
      ty += state.vy * frameDt;
      const proposedTx = tx;
      const proposedTy = ty;
      clampPan();
      if (tx !== proposedTx) state.vx = 0;
      if (ty !== proposedTy) state.vy = 0;
      applyTransform(false);
      const decay = Math.exp(-frameDt / 260);
      state.vx *= decay;
      state.vy *= decay;
    }
    if (Math.hypot(state.vx, state.vy) < 0.02 || (state.vx === 0 && state.vy === 0)) {
      inertiaRaf = null;
      return;
    }
    inertiaRaf = requestAnimationFrame((now) => applyInertiaFrame(state, now));
  }

  function startInertia(samples, now) {
    if (scale <= 1.001 || samples.length < 2) return;
    const recent = samples.filter((sample) => now - sample.t <= 120);
    if (recent.length < 2) return;
    const first = recent[0];
    const last = recent[recent.length - 1];
    const dt = last.t - first.t;
    if (dt < 5) return;
    let vx = (last.x - first.x) / dt;
    let vy = (last.y - first.y) / dt;
    const speed = Math.hypot(vx, vy);
    if (speed < 0.05) return;
    if (speed > MAX_INERTIA_SPEED) {
      vx = (vx / speed) * MAX_INERTIA_SPEED;
      vy = (vy / speed) * MAX_INERTIA_SPEED;
    }
    stopInertia();
    inertiaRaf = requestAnimationFrame((frameNow) => applyInertiaFrame({
      vx,
      vy,
      lastFrame: frameNow,
    }, frameNow));
  }

  function recordDragSample(dragState, x, y, now) {
    dragState.samples.push({ t: now, x, y });
    while (dragState.samples.length > 2 && now - dragState.samples[0].t > 120) {
      dragState.samples.shift();
    }
    if (dragState.samples.length > 12) dragState.samples.shift();
  }

  // ---------- HUD visibility & lock ----------
  function setHudVisible(visible) {
    hud.classList.toggle('is-faded', !visible);
    tip.classList.toggle('is-faded', !visible);
  }

  function scheduleHudFade(delay = HUD_IDLE_MS) {
    clearTimeout(hudTimer);
    if (uiLocked) return;
    hudTimer = setTimeout(() => {
      hudTimer = null;
      if (destroyed || uiLocked) return;
      if (hud.matches(':hover') || hud.contains(document.activeElement)) {
        scheduleHudFade(1200);
        return;
      }
      setHudVisible(false);
    }, delay);
  }

  function showHud() {
    if (destroyed || uiLocked) return;
    setHudVisible(true);
    scheduleHudFade();
  }

  function updateUiToggle() {
    uiToggle.innerHTML = `${icon(uiLocked ? 'eye' : 'eyeOff')}<span class="clean-hud-label">${uiLocked ? 'UI anzeigen' : 'UI ausblenden'}</span>`;
    uiToggle.setAttribute('aria-pressed', String(uiLocked));
    const label = uiLocked ? 'UI anzeigen (H)' : 'UI ausblenden (H)';
    uiToggle.setAttribute('aria-label', label);
    uiToggle.title = label;
  }

  function setUiLocked(locked) {
    if (destroyed) return;
    const next = Boolean(locked);
    if (uiLocked === next) return;
    uiLocked = next;
    overlay.classList.toggle('is-ui-locked', uiLocked);
    overlay.dataset.uiLocked = String(uiLocked);
    hud.inert = uiLocked;
    tip.inert = uiLocked;
    if (uiLocked) {
      hud.setAttribute('aria-hidden', 'true');
      clearTimeout(hudTimer);
      hudTimer = null;
      setHudVisible(false);
      joystick?.setSuspended(true);
      voiceControl?.setSuspended(true);
      if (voiceDock) {
        voiceDock.inert = true;
        voiceDock.setAttribute('aria-hidden', 'true');
      }
      if (overlay.contains(document.activeElement) && document.activeElement !== overlay) {
        overlay.focus({ preventScroll: true });
      }
    } else {
      hud.removeAttribute('aria-hidden');
      joystick?.setSuspended(false);
      if (voiceDock) {
        voiceDock.inert = false;
        voiceDock.removeAttribute('aria-hidden');
      }
      voiceControl?.setSuspended(false);
      showHud();
    }
    updateUiToggle();
  }

  function toggleUiLock() {
    if (uiLocked) setUiLocked(false);
    else setUiLocked(true);
  }

  function updateJoystickToggle() {
    const open = Boolean(joystick?.isOpen());
    joystickToggle.setAttribute('aria-pressed', String(open));
    const label = open ? 'Joystick ausblenden (J)' : 'Joystick anzeigen (J)';
    joystickToggle.setAttribute('aria-label', label);
    joystickToggle.title = label;
  }

  function setJoystickOpen(next) {
    if (!joystick) return;
    const target = Boolean(next);
    if (target && uiLocked) setUiLocked(false);
    joystick.setOpen(target);
    updateJoystickToggle();
    if (target) showHud();
  }

  function toggleJoystick() {
    if (!joystick) return;
    setJoystickOpen(!joystick.isOpen());
  }

  function handleJoystickMode(info) {
    overlay.dataset.joystickMode = info.mode;
    overlay.dataset.ptzProtocol = info.protocol || '';
    overlay.dataset.ptzError = info.error ? '1' : '0';
  }

  // ---------- native fullscreen ----------
  function fullscreenElement() {
    return document.fullscreenElement || document.webkitFullscreenElement || null;
  }

  function exitNativeFullscreen() {
    if (fullscreenElement() !== overlay) return;
    const exit = document.exitFullscreen || document.webkitExitFullscreen;
    if (!exit) return;
    try {
      const result = exit.call(document);
      if (result && typeof result.catch === 'function') result.catch(() => {});
    } catch { /* ignore unsupported fullscreen */ }
  }

  function updateFullscreenToggle() {
    const active = fullscreenElement() === overlay;
    fullscreenToggle.innerHTML = `${icon(active ? 'minimize' : 'maximize')}<span class="clean-hud-label">${active ? 'Vollbild beenden' : 'Vollbild'}</span>`;
    fullscreenToggle.setAttribute('aria-pressed', String(active));
    const label = active ? 'Vollbild beenden (V)' : 'Vollbild (V)';
    fullscreenToggle.setAttribute('aria-label', label);
    fullscreenToggle.title = label;
  }

  function syncFullscreenState() {
    const active = fullscreenElement() === overlay;
    if (active && directOpenFullscreen) closeOnFullscreenExit = true;
    overlay.dataset.cleanFullscreen = String(active);
    updateFullscreenToggle();
    return active;
  }

  function requestNativeFullscreen() {
    const request = overlay.requestFullscreen || overlay.webkitRequestFullscreen;
    if (!request) return;
    try {
      const result = request.call(overlay);
      if (result && typeof result.then === 'function') {
        result.then(() => {
          if (!destroyed) syncFullscreenState();
        }).catch(() => {});
      } else {
        syncFullscreenState();
      }
    } catch { /* ignore unsupported fullscreen */ }
  }

  function toggleFullscreen() {
    if (fullscreenElement() === overlay) exitNativeFullscreen();
    else requestNativeFullscreen();
  }

  function onFullscreenChange() {
    if (destroyed) return;
    const active = syncFullscreenState();
    if (!active && closeOnFullscreenExit) {
      closeOnFullscreenExit = false;
      close();
    }
  }
  document.addEventListener('fullscreenchange', onFullscreenChange);
  document.addEventListener('webkitfullscreenchange', onFullscreenChange);

  hud.addEventListener('pointerenter', () => {
    if (uiLocked) return;
    clearTimeout(hudTimer);
    hudTimer = null;
    setHudVisible(true);
  });
  hud.addEventListener('pointerleave', () => {
    if (!uiLocked) scheduleHudFade(900);
  });
  hud.addEventListener('focusin', () => {
    if (uiLocked) return;
    clearTimeout(hudTimer);
    hudTimer = null;
    setHudVisible(true);
  });
  hud.addEventListener('focusout', () => {
    if (!uiLocked) scheduleHudFade(1500);
  });

  // ---------- wheel zoom (normalized deltaMode, Ctrl+wheel included) ----------
  function onWheel(event) {
    event.preventDefault();
    const unit = event.deltaMode === 1 ? 16
      : event.deltaMode === 2 ? (viewport.clientHeight || window.innerHeight)
        : 1;
    const delta = clamp(event.deltaY * unit, -600, 600);
    const factor = clamp(Math.exp(-delta * 0.0015), 0.35, 2.8);
    zoomAt(scale * factor, event.clientX, event.clientY, false);
    if (!uiLocked) showHud();
  }
  viewport.addEventListener('wheel', onWheel, { passive: false });

  // ---------- pointer pan / pinch / double tap / inertia ----------
  function onPointerDown(event) {
    if (!event.isTrusted) return;
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    lastPointerType = event.pointerType || 'mouse';
    event.preventDefault();
    stopInertia();
    try { viewport.setPointerCapture(event.pointerId); } catch { /* ignore */ }
    const now = performance.now();
    pointers.set(event.pointerId, {
      x: event.clientX,
      y: event.clientY,
      startX: event.clientX,
      startY: event.clientY,
      startT: now,
      moved: false,
    });
    if (pointers.size === 1) {
      drag = {
        pointerId: event.pointerId,
        x: event.clientX,
        y: event.clientY,
        tx,
        ty,
        samples: [{ t: now, x: event.clientX, y: event.clientY }],
      };
      pinch = null;
      viewport.classList.add('is-dragging');
      img.classList.remove('is-animating');
    } else if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      a.moved = true;
      b.moved = true;
      drag = null;
      pinch = {
        dist: Math.hypot(a.x - b.x, a.y - b.y) || 1,
        scale,
        tx,
        ty,
        cx: (a.x + b.x) / 2,
        cy: (a.y + b.y) / 2,
      };
      viewport.classList.remove('is-dragging');
      img.classList.remove('is-animating');
      lastTap = { time: 0, x: 0, y: 0 };
    }
    if (!uiLocked) showHud();
  }

  function onPointerMove(event) {
    if (!event.isTrusted) return;
    const p = pointers.get(event.pointerId);
    if (!p) return;
    const now = performance.now();
    p.x = event.clientX;
    p.y = event.clientY;
    if (Math.hypot(event.clientX - p.startX, event.clientY - p.startY) > TAP_MOVE_PX) p.moved = true;

    if (pointers.size === 1 && drag && drag.pointerId === event.pointerId) {
      if (p.moved && scale > 1.001) {
        recordDragSample(drag, event.clientX, event.clientY, now);
        tx = drag.tx + (event.clientX - drag.x);
        ty = drag.ty + (event.clientY - drag.y);
        clampPan();
        applyTransform(false);
      }
    } else if (pointers.size === 2 && pinch) {
      const [a, b] = [...pointers.values()];
      const dist = Math.hypot(a.x - b.x, a.y - b.y) || 1;
      const midX = (a.x + b.x) / 2;
      const midY = (a.y + b.y) / 2;
      const nextScale = clamp(pinch.scale * (dist / pinch.dist), MIN_SCALE, MAX_SCALE);
      const rect = viewport.getBoundingClientRect();
      const c0x = pinch.cx - (rect.left + rect.width / 2);
      const c0y = pinch.cy - (rect.top + rect.height / 2);
      const c1x = midX - (rect.left + rect.width / 2);
      const c1y = midY - (rect.top + rect.height / 2);
      const factor = nextScale / pinch.scale;
      tx = c1x - (c0x - pinch.tx) * factor;
      ty = c1y - (c0y - pinch.ty) * factor;
      scale = nextScale;
      clampPan();
      applyTransform(false);
    }
  }

  function onPointerEnd(event) {
    if (!event.isTrusted) return;
    const p = pointers.get(event.pointerId);
    if (!p) return;
    const now = performance.now();
    if (typeof event.clientX === 'number' && typeof event.clientY === 'number') {
      p.x = event.clientX;
      p.y = event.clientY;
    }
    pointers.delete(event.pointerId);
    try { viewport.releasePointerCapture(event.pointerId); } catch { /* ignore */ }
    if (pointers.size === 0) {
      viewport.classList.remove('is-dragging');
      const activeDrag = drag;
      const wasDrag = Boolean(activeDrag) && p.moved;
      if (wasDrag && event.type === 'pointerup' && activeDrag) {
        recordDragSample(activeDrag, event.clientX, event.clientY, now);
      }
      const samples = activeDrag?.samples || [];
      drag = null;
      pinch = null;
      const duration = now - p.startT;
      const wasTap = !p.moved && duration < TAP_MAX_MS && event.type === 'pointerup';
      if (wasTap) {
        if (uiLocked) {
          setUiLocked(false);
        } else if (lastPointerType !== 'mouse') {
          const isDoubleTap = now - lastTap.time < DOUBLE_TAP_MS
            && Math.hypot(event.clientX - lastTap.x, event.clientY - lastTap.y) < DOUBLE_TAP_DIST_PX;
          if (isDoubleTap) {
            lastTap = { time: 0, x: 0, y: 0 };
            toggleZoomAt(event.clientX, event.clientY);
          } else {
            lastTap = { time: now, x: event.clientX, y: event.clientY };
            showHud();
          }
        } else {
          lastTap = { time: 0, x: 0, y: 0 };
          showHud();
        }
      } else {
        if (wasDrag && event.type === 'pointerup') startInertia(samples, now);
        lastTap = { time: 0, x: 0, y: 0 };
        if (!uiLocked) showHud();
      }
    } else if (pointers.size === 1) {
      const [[remainingId, only]] = [...pointers.entries()];
      drag = {
        pointerId: remainingId,
        x: only.x,
        y: only.y,
        tx,
        ty,
        samples: [{ t: now, x: only.x, y: only.y }],
      };
      pinch = null;
      viewport.classList.add('is-dragging');
      img.classList.remove('is-animating');
    }
  }

  viewport.addEventListener('pointerdown', onPointerDown);
  viewport.addEventListener('pointermove', onPointerMove);
  viewport.addEventListener('pointerup', onPointerEnd);
  viewport.addEventListener('pointercancel', onPointerEnd);
  viewport.addEventListener('dblclick', (event) => {
    if (lastPointerType !== 'mouse') return;
    event.preventDefault();
    toggleZoomAt(event.clientX, event.clientY);
    showHud();
  });
  viewport.addEventListener('dragstart', (event) => event.preventDefault());
  viewport.addEventListener('touchmove', (event) => event.preventDefault(), { passive: false });

  function preventGesture(event) {
    event.preventDefault();
  }
  for (const type of ['gesturestart', 'gesturechange', 'gestureend']) {
    overlay.addEventListener(type, preventGesture, { passive: false });
  }

  // Reveal HUD on pointer movement anywhere on the stage (never while UI is locked).
  overlay.addEventListener('pointermove', (event) => {
    if (!event.isTrusted || uiLocked) return;
    if (event.pointerType === 'touch') return;
    if (event.target instanceof Element && event.target.closest('[data-clean-hud], [data-joystick-panel], [data-clean-voice]')) return;
    const now = performance.now();
    if (now - lastHudShow > 120) {
      lastHudShow = now;
      showHud();
    }
  }, { passive: true });
  overlay.addEventListener('pointerdown', (event) => {
    if (!event.isTrusted || uiLocked) return;
    if (event.pointerType === 'touch'
      && !(event.target instanceof Element && event.target.closest('[data-clean-hud], [data-joystick-panel], [data-clean-voice]'))) {
      showHud();
    }
  }, { passive: true });

  // ---------- keyboard ----------
  function isTextTarget(target) {
    return target instanceof Element
      && ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName);
  }

  function onKeyDown(event) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const key = event.key;
    const target = event.target instanceof Element ? event.target : null;
    if (isTextTarget(target)) return;
    const inPanel = Boolean(target && target.closest('[data-joystick-panel]'));

    if (key === 'Escape' || key === 'f' || key === 'F') {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (key === 'h' || key === 'H') {
      event.preventDefault();
      event.stopPropagation();
      toggleUiLock();
      return;
    }
    if (key === 'j' || key === 'J') {
      event.preventDefault();
      event.stopPropagation();
      if (uiLocked) setUiLocked(false);
      toggleJoystick();
      return;
    }
    if (key === 'v' || key === 'V') {
      event.preventDefault();
      event.stopPropagation();
      toggleFullscreen();
      return;
    }
    if (key === 'e' || key === 'E') {
      if (uiLocked) {
        event.preventDefault();
        event.stopPropagation();
        setUiLocked(false);
      } else if (!inPanel) {
        event.preventDefault();
        event.stopPropagation();
        showHud();
      }
      return;
    }
    if (key === 'Enter' && uiLocked) {
      if (!inPanel) {
        event.preventDefault();
        event.stopPropagation();
        setUiLocked(false);
      }
      return;
    }
    if (inPanel) return;
    const handled = ['+', '=', '-', '_', '0', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(key);
    if (!handled) return;
    event.preventDefault();
    event.stopPropagation();
    showHud();
    const center = viewportCenter();
    if (key === '+' || key === '=') {
      zoomAt(scale * ZOOM_STEP, center.x, center.y, true);
    } else if (key === '-' || key === '_') {
      zoomAt(scale / ZOOM_STEP, center.x, center.y, true);
    } else if (key === '0') {
      resetZoom(true);
    } else if (key === 'ArrowLeft') {
      panBy(-80, 0);
    } else if (key === 'ArrowRight') {
      panBy(80, 0);
    } else if (key === 'ArrowUp') {
      panBy(0, -80);
    } else if (key === 'ArrowDown') {
      panBy(0, 80);
    }
  }
  document.addEventListener('keydown', onKeyDown, true);

  hud.addEventListener('click', (event) => {
    const btn = event.target instanceof Element ? event.target.closest('button') : null;
    if (!btn || uiLocked) return;
    const center = viewportCenter();
    if (btn.hasAttribute('data-clean-exit')) {
      close();
    } else if (btn.hasAttribute('data-clean-zoom-in')) {
      zoomAt(scale * ZOOM_STEP, center.x, center.y, true);
      showHud();
    } else if (btn.hasAttribute('data-clean-zoom-out')) {
      zoomAt(scale / ZOOM_STEP, center.x, center.y, true);
      showHud();
    } else if (btn.hasAttribute('data-clean-reset')) {
      resetZoom(true);
      showHud();
    } else if (btn.hasAttribute('data-clean-joystick-toggle')) {
      toggleJoystick();
    } else if (btn.hasAttribute('data-clean-ui-toggle')) {
      setUiLocked(true);
    } else if (btn.hasAttribute('data-clean-fullscreen')) {
      toggleFullscreen();
    }
  });

  function onResize() {
    stopInertia();
    clampPan();
    applyTransform(false);
  }
  window.addEventListener('resize', onResize);
  window.visualViewport?.addEventListener('resize', onResize);

  // ---------- joystick panel ----------
  joystick = createJoystickPanel({
    camera,
    isAdmin: admin,
    controls: {
      getScale: () => scale,
      isAtRest: () => scale <= 1.001 && Math.abs(tx) < 0.5 && Math.abs(ty) < 0.5,
      panBy,
      zoomStep,
      resetView: () => resetZoom(true),
      virtualDrive,
    },
    onModeChange: handleJoystickMode,
  });
  overlay.appendChild(joystick.element);

  // ---------- push-to-talk voice dock (bottom-left, admin + state.voice only) ----------
  if (admin && camera?.state?.voice && typeof camera.state.voice === 'object') {
    voiceDock = el('<div class="clean-voice" data-clean-voice></div>');
    voiceControl = createVoiceControl({
      camera,
      variant: 'dock',
      isAdmin: admin,
      csrfToken: store.state.csrfToken,
    });
    voiceDock.appendChild(voiceControl.element);
    overlay.appendChild(voiceDock);
  }
  updateJoystickToggle();
  updateUiToggle();
  updateFullscreenToggle();

  function suppressBodyPortals() {
    for (const node of document.querySelectorAll('body > *')) {
      if (node === appRoot || node === overlay) continue;
      if (['SCRIPT', 'STYLE', 'LINK', 'NOSCRIPT'].includes(node.tagName)) continue;
      suppressedPortals.push({
        node,
        inert: Boolean(node.inert),
        ariaHidden: node.getAttribute('aria-hidden'),
        display: node.style.getPropertyValue('display'),
        displayPriority: node.style.getPropertyPriority('display'),
      });
      node.inert = true;
      node.setAttribute('aria-hidden', 'true');
      node.style.setProperty('display', 'none', 'important');
    }
  }

  function restoreBodyPortals() {
    for (const saved of suppressedPortals.splice(0)) {
      const { node } = saved;
      if (!node) continue;
      node.inert = saved.inert;
      if (saved.ariaHidden === null) node.removeAttribute('aria-hidden');
      else node.setAttribute('aria-hidden', saved.ariaHidden);
      if (saved.display) node.style.setProperty('display', saved.display, saved.displayPriority);
      else node.style.removeProperty('display');
    }
  }

  function close() {
    if (destroyed) return;
    destroyed = true;
    exitNativeFullscreen();
    document.removeEventListener('fullscreenchange', onFullscreenChange);
    document.removeEventListener('webkitfullscreenchange', onFullscreenChange);
    stopInertia();
    clearTimeout(hudTimer);
    hudTimer = null;
    clearTimeout(animTimer);
    animTimer = null;
    clearInterval(snapshotTimer);
    snapshotTimer = null;
    snapshotRetry?.cancel();
    snapshotRetry = null;
    stopStreamWatchdog();
    joystick?.destroy();
    joystick = null;
    voiceControl?.destroy();
    voiceControl = null;
    voiceDock?.remove();
    voiceDock = null;
    document.removeEventListener('keydown', onKeyDown, true);
    window.removeEventListener('resize', onResize);
    window.visualViewport?.removeEventListener('resize', onResize);
    img.removeAttribute('src');
    overlay.remove();
    document.documentElement.classList.remove('clean-mode');
    restoreBodyPortals();
    if (appRoot) {
      appRoot.inert = false;
      if (prevAriaHidden === null) appRoot.removeAttribute('aria-hidden');
      else appRoot.setAttribute('aria-hidden', prevAriaHidden);
    }
    if (activeClose === close) activeClose = null;
    try { opener?.focus?.({ preventScroll: true }); } catch { /* ignore */ }
    if (typeof onExit === 'function') onExit();
  }

  // ---------- mount ----------
  document.documentElement.classList.add('clean-mode');
  if (appRoot) {
    appRoot.inert = true;
    appRoot.setAttribute('aria-hidden', 'true');
  }
  document.body.appendChild(overlay);
  suppressBodyPortals();
  activeClose = close;
  if (fullscreen) requestNativeFullscreen();
  if (showJoystick) {
    joystick.setOpen(true);
    updateJoystickToggle();
  }
  applyTransform(false);
  overlay.focus({ preventScroll: true });
  requestAnimationFrame(() => {
    if (destroyed) return;
    setHudVisible(true);
    scheduleHudFade(3200);
  });

  return { close };
}
