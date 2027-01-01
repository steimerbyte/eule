// On-screen joystick panel for the clean/zen stage: analog stick pans the image
// (virtual) or camera (PTZ), +/− buttons zoom; virtual mode falls back automatically.
import { el } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';

const DEADZONE = 0.12;
const PTZ_MOVE_INTERVAL_MS = 180;
const MANUAL_PULSE_MS = 180;
const MANUAL_VELOCITY = 0.6;
const DETECT_POLL_MS = 2000;
const DETECT_TIMEOUT_MS = 15000;
const PTZ_ERROR_TEXT = 'PTZ nicht erreichbar – virtuelle Steuerung aktiv';
const VIRTUAL_HINT = 'Joystick: X/Y verschieben · +/− zoomen';
const PTZ_HINT = 'Joystick: schwenken/neigen · +/− Zoom';
const VIRTUAL_MIN_SCALE_NOTE = 'Erst mit + hineinzoomen, dann verschieben';

const ACTION_LABELS = {
  virtual: {
    'zoom-in': 'Hineinzoomen',
    'zoom-out': 'Herauszoomen',
  },
  ptz: {
    'zoom-in': 'PTZ-Zoom vergrößern',
    'zoom-out': 'PTZ-Zoom verkleinern',
  },
};

const KEY_MOVE_VECTORS = {
  up: { pan: 0, tilt: MANUAL_VELOCITY },
  down: { pan: 0, tilt: -MANUAL_VELOCITY },
  left: { pan: -MANUAL_VELOCITY, tilt: 0 },
  right: { pan: MANUAL_VELOCITY, tilt: 0 },
  'zoom-in': { zoom: MANUAL_VELOCITY },
  'zoom-out': { zoom: -MANUAL_VELOCITY },
};
const ARROW_ACTIONS = { ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down' };
const ZOOM_KEYS = { '+': 'zoom-in', '=': 'zoom-in', '-': 'zoom-out', '_': 'zoom-out' };

function normalizePtz(raw) {
  if (!raw || typeof raw !== 'object') {
    return { available: false, protocol: null, detected: false, reason: null, detected_at: null };
  }
  const protocol = raw.protocol === 'onvif' || raw.protocol === 'v4l2'
    ? raw.protocol
    : (raw.protocol ? String(raw.protocol) : null);
  return {
    available: raw.available === true,
    protocol,
    detected: raw.detected === true,
    reason: typeof raw.reason === 'string' && raw.reason ? raw.reason : null,
    detected_at: raw.detected_at || null,
  };
}

function samePtz(a, b) {
  return a.available === b.available
    && a.protocol === b.protocol
    && a.detected === b.detected
    && a.reason === b.reason
    && a.detected_at === b.detected_at;
}

function protocolLabel(protocol) {
  if (protocol === 'onvif') return 'ONVIF';
  if (protocol === 'v4l2') return 'V4L2';
  return protocol ? String(protocol).toUpperCase() : 'PTZ';
}

function errorStatus(err) {
  return Number(err?.status ?? 0);
}

/** Convert a clamped unit-circle stick offset (screen y-down) into deadzone-adjusted axes (y-up). */
function stickVector(screenX, screenY) {
  let rawX = screenX;
  let rawY = screenY;
  const length = Math.hypot(rawX, rawY);
  if (length > 1) {
    rawX /= length;
    rawY /= length;
  }
  const magnitude = Math.hypot(rawX, rawY);
  const knobX = rawX;
  const knobY = rawY;
  if (magnitude <= DEADZONE) return { x: 0, y: 0, knobX, knobY };
  const scaled = (magnitude - DEADZONE) / (1 - DEADZONE);
  return {
    x: (rawX / magnitude) * scaled,
    y: (-rawY / magnitude) * scaled,
    knobX,
    knobY,
  };
}

function roundVelocity(value) {
  return Number(value.toFixed(3));
}

/**
 * createJoystickPanel({ camera, isAdmin, controls, onModeChange })
 * controls: { getScale, isAtRest, panBy, zoomStep, resetView, virtualDrive }
 */
export function createJoystickPanel({ camera = null, isAdmin = false, controls, onModeChange = null } = {}) {
  const rawId = camera?.id;
  const cameraId = rawId === null || rawId === undefined || String(rawId) === '' ? null : rawId;
  const hasCameraId = cameraId !== null;

  const root = el(`
    <aside class="clean-joystick" data-joystick-panel data-joystick-mode="virtual" data-ptz-protocol="" hidden aria-label="Joystick – Kamera verschieben und zoomen" role="region">
      <div class="joy-head">
        <span class="joy-mode-badge" data-joy-mode-badge><span class="joy-spinner" data-joy-spinner aria-hidden="true" hidden></span><span data-joy-mode-text>Virtuell</span></span>
      </div>
      <div class="joy-hint" data-joy-hint>Joystick: X/Y verschieben · +/− zoomen</div>
      <div class="joy-note" data-joy-note hidden></div>
      <div class="joy-error" data-joy-error role="alert" hidden></div>
      <div class="joy-pad-wrap">
        <div class="joy-pad" data-joy-pad tabindex="0" role="group" aria-label="Joystick: X/Y verschieben">
          <div class="joy-knob" data-joy-knob aria-hidden="true"></div>
        </div>
      </div>
      <div class="joy-controls" data-joy-controls>
        <div class="joy-zoom" role="group" aria-label="Zoomen">
          <button type="button" class="joy-btn" data-joy-action="zoom-in" aria-label="Hineinzoomen" title="Hineinzoomen">${icon('plus')}</button>
          <button type="button" class="joy-btn" data-joy-action="zoom-out" aria-label="Herauszoomen" title="Herauszoomen">${icon('minus')}</button>
        </div>
      </div>
      <div class="joy-status" data-joy-status aria-live="polite"></div>
    </aside>`);

  const badgeEl = root.querySelector('[data-joy-mode-badge]');
  const modeTextEl = root.querySelector('[data-joy-mode-text]');
  const spinnerEl = root.querySelector('[data-joy-spinner]');
  const hintEl = root.querySelector('[data-joy-hint]');
  const noteEl = root.querySelector('[data-joy-note]');
  const errorEl = root.querySelector('[data-joy-error]');
  const padEl = root.querySelector('[data-joy-pad]');
  const knobEl = root.querySelector('[data-joy-knob]');
  const controlsEl = root.querySelector('[data-joy-controls]');
  const statusEl = root.querySelector('[data-joy-status]');
  const actionButtons = {};
  for (const btn of root.querySelectorAll('[data-joy-action]')) {
    actionButtons[btn.dataset.joyAction] = btn;
  }

  let destroyed = false;
  let open = false;
  let suspended = false;
  let suspendedAt = 0;
  let mode = 'virtual';
  let ptz = normalizePtz(camera?.state?.ptz);
  let ptzFailed = false;
  let detectRequested = false;
  let detectUnavailable = false;
  let detectTimedOut = false;
  let detectStartedAt = 0;
  let detectInFlight = false;
  let detectPollTimer = null;
  let pollToken = 0;

  let ptzMovingSent = false;
  let ptzBusy = 0;
  let ptzChain = Promise.resolve();
  let pendingPadVector = null;
  let lastSentVector = null;
  let lastMoveAt = 0;
  let padTimer = null;

  let padPointerId = null;
  let padRect = null;
  let padKnobHalf = 24;
  let padVector = { x: 0, y: 0 };
  let padRaf = null;
  let padLastFrame = 0;
  let springTimer = null;

  let holdState = null;
  let pulseTimer = null;
  let pulseBtn = null;
  let statusTimer = null;
  let globalListenersAttached = false;

  function ptzUrl() {
    return `/cameras/${encodeURIComponent(String(cameraId))}/ptz`;
  }

  function stateUrl() {
    return `/cameras/${encodeURIComponent(String(cameraId))}/state`;
  }

  function computeMode() {
    if (ptzFailed || !isAdmin) return 'virtual';
    if (ptz.available && ptz.detected) return 'ptz';
    if (!hasCameraId) return 'virtual';
    if (!ptz.detected && !detectUnavailable && !detectTimedOut) return 'detecting';
    return 'virtual';
  }

  function flashStatus(message, duration = 1600) {
    if (!statusEl) return;
    clearTimeout(statusTimer);
    statusEl.textContent = message || '';
    if (message) {
      statusTimer = setTimeout(() => {
        statusTimer = null;
        if (!destroyed) statusEl.textContent = '';
      }, duration);
    }
  }

  function applyActionLabels(forMode) {
    const labels = forMode === 'ptz' ? ACTION_LABELS.ptz : ACTION_LABELS.virtual;
    for (const [action, label] of Object.entries(labels)) {
      const btn = actionButtons[action];
      if (!btn) continue;
      btn.setAttribute('aria-label', label);
      btn.title = label;
    }
  }

  function refreshView() {
    if (destroyed) return;
    const virtualLike = mode !== 'ptz';
    const zoomed = controls?.getScale ? controls.getScale() > 1.001 : false;
    const notes = [];
    if (!isAdmin && (ptz.available || Boolean(ptz.protocol))) notes.push('PTZ nur für Admins');
    else if (isAdmin && detectTimedOut && !ptz.detected && !ptzFailed) notes.push('PTZ-Erkennung ohne Ergebnis');
    if (virtualLike && !zoomed) notes.push(VIRTUAL_MIN_SCALE_NOTE);
    const note = notes.join(' · ');
    if (noteEl.textContent !== note) noteEl.textContent = note;
    noteEl.hidden = !note;
  }

  function updateMode() {
    const previous = mode;
    mode = computeMode();
    const activeProtocol = mode === 'ptz' ? (ptz.protocol || '') : '';
    root.dataset.joystickMode = mode;
    root.dataset.ptzProtocol = activeProtocol;
    root.dataset.ptzError = ptzFailed ? '1' : '0';
    spinnerEl.hidden = mode !== 'detecting';
    modeTextEl.textContent = mode === 'ptz'
      ? `PTZ aktiv · ${protocolLabel(ptz.protocol)}`
      : mode === 'detecting'
        ? 'PTZ wird erkannt …'
        : 'Virtuell';
    hintEl.textContent = mode === 'ptz' ? PTZ_HINT : VIRTUAL_HINT;

    errorEl.hidden = !ptzFailed;
    errorEl.textContent = ptzFailed ? PTZ_ERROR_TEXT : '';

    const guestHint = !isAdmin && (ptz.available || Boolean(ptz.protocol));

    badgeEl.title = guestHint
      ? 'PTZ nur für Admins'
      : (mode === 'virtual' && ptz.reason ? ptz.reason : '');

    padEl.setAttribute(
      'aria-label',
      mode === 'ptz'
        ? 'Joystick: links/rechts schwenken, oben/unten neigen'
        : 'Joystick: X/Y verschieben',
    );
    applyActionLabels(mode);

    if (previous !== mode) {
      if (previous === 'ptz' && mode !== 'ptz') {
        cancelManualInteraction();
        stopPtzMotion();
      }
      if (mode === 'ptz' && previous !== 'ptz' && padPointerId !== null) {
        updatePadVector(padVector);
      }
    }
    refreshView();
    if (typeof onModeChange === 'function') {
      onModeChange({
        mode,
        protocol: activeProtocol || null,
        ptz: { ...ptz },
        error: ptzFailed ? PTZ_ERROR_TEXT : null,
      });
    }
  }

  function applyPtz(raw) {
    const next = normalizePtz(raw);
    if (samePtz(next, ptz)) return false;
    ptz = next;
    updateMode();
    return true;
  }

  // ---------- detection / polling ----------
  function stopDetectionPolling() {
    if (detectPollTimer) {
      clearInterval(detectPollTimer);
      detectPollTimer = null;
    }
    pollToken += 1;
    detectInFlight = false;
  }

  function markDetectUnavailable(err) {
    detectUnavailable = true;
    ptz = {
      ...ptz,
      available: false,
      detected: true,
      reason: ptz.reason || err?.message || 'PTZ nicht verfügbar',
    };
    stopDetectionPolling();
    updateMode();
  }

  function pollDetectionState() {
    if (destroyed || !open || suspended || !isAdmin || !hasCameraId) return;
    if (ptz.detected || ptzFailed || detectUnavailable) {
      stopDetectionPolling();
      return;
    }
    if (detectTimedOut) return;
    if (!detectStartedAt) detectStartedAt = performance.now();
    if (performance.now() - detectStartedAt > DETECT_TIMEOUT_MS) {
      detectTimedOut = true;
      stopDetectionPolling();
      updateMode();
      return;
    }
    if (detectInFlight) return;
    detectInFlight = true;
    const token = ++pollToken;
    api(stateUrl(), { timeout: 8000 })
      .then((state) => {
        if (destroyed || token !== pollToken) return;
        if (state && typeof state === 'object' && Object.prototype.hasOwnProperty.call(state, 'ptz')) {
          applyPtz(state.ptz);
          if (ptz.detected) stopDetectionPolling();
        }
      })
      .catch((err) => {
        if (destroyed || token !== pollToken) return;
        const status = errorStatus(err);
        if (status === 403 || status === 404) markDetectUnavailable(err);
      })
      .finally(() => {
        if (token === pollToken) detectInFlight = false;
      });
  }

  function requestDetection() {
    api(ptzUrl(), { method: 'POST', body: { action: 'detect' }, timeout: 10000 })
      .then((result) => {
        if (destroyed) return;
        if (result?.ptz) {
          applyPtz(result.ptz);
          if (ptz.detected) {
            stopDetectionPolling();
            return;
          }
        }
        pollDetectionState();
      })
      .catch((err) => {
        if (destroyed) return;
        const status = errorStatus(err);
        if (status === 403 || status === 404 || status === 409) {
          markDetectUnavailable(err);
        }
      });
  }

  function startDetectionIfNeeded() {
    if (destroyed || !open || suspended || !isAdmin || !hasCameraId) return;
    updateMode();
    if (ptz.detected || ptzFailed || detectUnavailable || detectTimedOut) {
      stopDetectionPolling();
      return;
    }
    if (!detectRequested) {
      detectRequested = true;
      requestDetection();
    } else {
      pollDetectionState();
    }
    if (!detectPollTimer) {
      detectPollTimer = setInterval(pollDetectionState, DETECT_POLL_MS);
    }
  }

  // ---------- PTZ command queue (serialized, stops stay ordered after moves) ----------
  function enqueuePtz(body) {
    ptzBusy += 1;
    const run = ptzChain
      .then(() => {
        if (destroyed && body.action !== 'stop') return null;
        return api(ptzUrl(), { method: 'POST', body, timeout: 8000 });
      })
      .catch((err) => {
        if (body.action !== 'stop') handlePtzFailure(err);
        return null;
      })
      .finally(() => {
        ptzBusy = Math.max(0, ptzBusy - 1);
        if (!destroyed && pendingPadVector && mode === 'ptz' && !ptzFailed) maybeRequestPadSend();
      });
    ptzChain = run;
    return run;
  }

  function stopPtzMotion() {
    pendingPadVector = null;
    lastSentVector = null;
    if (padTimer) {
      clearTimeout(padTimer);
      padTimer = null;
    }
    if (pulseTimer) {
      clearTimeout(pulseTimer);
      pulseTimer = null;
    }
    if (pulseBtn) {
      pulseBtn.classList.remove('is-active');
      pulseBtn = null;
    }
    if (!ptzMovingSent) return;
    ptzMovingSent = false;
    enqueuePtz({ action: 'stop' });
  }

  function stopPtzExplicit() {
    cancelManualInteraction();
    pendingPadVector = null;
    lastSentVector = null;
    if (padTimer) {
      clearTimeout(padTimer);
      padTimer = null;
    }
    if (pulseTimer) {
      clearTimeout(pulseTimer);
      pulseTimer = null;
    }
    if (pulseBtn) {
      pulseBtn.classList.remove('is-active');
      pulseBtn = null;
    }
    ptzMovingSent = false;
    enqueuePtz({ action: 'stop' });
    flashStatus('Stopp gesendet');
  }

  function handlePtzFailure() {
    if (destroyed || ptzFailed) return;
    ptzFailed = true;
    pendingPadVector = null;
    lastSentVector = null;
    if (padTimer) {
      clearTimeout(padTimer);
      padTimer = null;
    }
    if (pulseTimer) {
      clearTimeout(pulseTimer);
      pulseTimer = null;
    }
    if (pulseBtn) {
      pulseBtn.classList.remove('is-active');
      pulseBtn = null;
    }
    if (holdState) {
      const { btn, pointerId } = holdState;
      holdState = null;
      btn.classList.remove('is-active');
      try { btn.releasePointerCapture(pointerId); } catch { /* ignore */ }
    }
    ptzMovingSent = false;
    updateMode();
  }

  function sendPadMoveNow() {
    const vec = pendingPadVector;
    if (!vec) return;
    lastMoveAt = performance.now();
    lastSentVector = { x: vec.x, y: vec.y };
    ptzMovingSent = true;
    enqueuePtz({
      action: 'move',
      pan: roundVelocity(vec.x),
      tilt: roundVelocity(vec.y),
    });
  }

  function maybeRequestPadSend() {
    if (destroyed || ptzFailed || mode !== 'ptz' || !pendingPadVector) return;
    if (lastSentVector) {
      const changed = Math.hypot(
        pendingPadVector.x - lastSentVector.x,
        pendingPadVector.y - lastSentVector.y,
      ) > 0.02;
      if (!changed) return;
    }
    if (padTimer) return;
    const wait = lastSentVector
      ? Math.max(0, PTZ_MOVE_INTERVAL_MS - (performance.now() - lastMoveAt))
      : 0;
    if (wait > 0) {
      padTimer = setTimeout(() => {
        padTimer = null;
        maybeRequestPadSend();
      }, wait);
      return;
    }
    if (ptzBusy > 0) return;
    sendPadMoveNow();
  }

  function updatePadVector(vec) {
    if (ptzFailed || mode !== 'ptz') {
      if (ptzMovingSent) stopPtzMotion();
      return;
    }
    const magnitude = Math.hypot(vec.x, vec.y);
    if (magnitude < 0.001) {
      pendingPadVector = null;
      if (padTimer) {
        clearTimeout(padTimer);
        padTimer = null;
      }
      stopPtzMotion();
      return;
    }
    pendingPadVector = { x: vec.x, y: vec.y };
    if (!lastSentVector) {
      if (padTimer) {
        clearTimeout(padTimer);
        padTimer = null;
      }
      if (ptzBusy > 0) return;
      sendPadMoveNow();
      return;
    }
    maybeRequestPadSend();
  }

  // ---------- manual buttons ----------
  function buttonMoveBody(action) {
    const vec = KEY_MOVE_VECTORS[action];
    const body = { action: 'move' };
    if (!vec) return body;
    if (vec.pan) body.pan = vec.pan;
    if (vec.tilt) body.tilt = vec.tilt;
    if (vec.zoom) body.zoom = vec.zoom;
    return body;
  }

  function clearPressFlagSoon(btn) {
    if (!btn) return;
    setTimeout(() => {
      if (btn.dataset.joyPressed === '1') delete btn.dataset.joyPressed;
    }, 0);
  }

  function endManualHold(pointerId) {
    if (!holdState || (pointerId !== undefined && holdState.pointerId !== pointerId)) return;
    const { btn, pointerId: heldPointerId } = holdState;
    holdState = null;
    btn.classList.remove('is-active');
    try { btn.releasePointerCapture(heldPointerId); } catch { /* ignore */ }
    clearPressFlagSoon(btn);
    stopPtzMotion();
  }

  function cancelManualInteraction() {
    if (holdState) {
      const { btn, pointerId } = holdState;
      holdState = null;
      btn.classList.remove('is-active');
      try { btn.releasePointerCapture(pointerId); } catch { /* ignore */ }
      clearPressFlagSoon(btn);
    }
    if (pulseTimer) {
      clearTimeout(pulseTimer);
      pulseTimer = null;
    }
    if (pulseBtn) {
      pulseBtn.classList.remove('is-active');
      pulseBtn = null;
    }
  }

  function startManualHold(action, btn, pointerId) {
    if (mode !== 'ptz' || ptzFailed || !KEY_MOVE_VECTORS[action]) return;
    cancelPadInteraction();
    cancelManualInteraction();
    if (ptzMovingSent) stopPtzMotion();
    holdState = { action, pointerId, btn };
    btn.classList.add('is-active');
    ptzMovingSent = true;
    enqueuePtz(buttonMoveBody(action));
  }

  function sendPtzPulse(action, btn) {
    if (mode !== 'ptz' || ptzFailed || !KEY_MOVE_VECTORS[action]) return;
    cancelPadInteraction();
    cancelManualInteraction();
    if (ptzMovingSent) stopPtzMotion();
    if (btn) btn.classList.add('is-active');
    ptzMovingSent = true;
    enqueuePtz(buttonMoveBody(action));
    pulseBtn = btn || null;
    pulseTimer = setTimeout(() => {
      pulseTimer = null;
      if (pulseBtn) {
        pulseBtn.classList.remove('is-active');
        pulseBtn = null;
      }
      stopPtzMotion();
    }, MANUAL_PULSE_MS);
  }

  function handleActionClick(action, btn) {
    if (mode === 'ptz' && !ptzFailed) {
      sendPtzPulse(action, btn);
      return;
    }
    if (action === 'zoom-in') controls.zoomStep(1.25);
    else if (action === 'zoom-out') controls.zoomStep(1 / 1.25);
  }

  function onControlsPointerDown(event) {
    if (!event.isTrusted) return;
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    const btn = event.target instanceof Element ? event.target.closest('button[data-joy-action]') : null;
    if (!btn || btn.disabled) return;
    const action = btn.dataset.joyAction;
    if (mode !== 'ptz' || ptzFailed) return;
    try { btn.setPointerCapture(event.pointerId); } catch { /* ignore */ }
    btn.dataset.joyPressed = '1';
    startManualHold(action, btn, event.pointerId);
  }

  function onControlsPointerEnd(event) {
    if (!event.isTrusted) return;
    if (!holdState || holdState.pointerId !== event.pointerId) return;
    endManualHold(event.pointerId);
  }

  function onControlsClick(event) {
    const btn = event.target instanceof Element ? event.target.closest('button[data-joy-action]') : null;
    if (!btn || btn.disabled) return;
    if (btn.dataset.joyPressed === '1') {
      delete btn.dataset.joyPressed;
      return;
    }
    handleActionClick(btn.dataset.joyAction, btn);
  }

  // ---------- analog joystick pad ----------
  function setKnob(knobX, knobY, useBase) {
    if (useBase) {
      knobEl.style.transform = '';
      return;
    }
    const travel = Math.max(1, (padRect ? padRect.width / 2 : 74) - padKnobHalf);
    knobEl.style.transform = `translate(calc(-50% + ${(knobX * travel).toFixed(1)}px), calc(-50% + ${(knobY * travel).toFixed(1)}px))`;
  }

  function resetPadVisual() {
    if (springTimer) {
      clearTimeout(springTimer);
      springTimer = null;
    }
    padEl.classList.remove('is-active', 'is-springing');
    setKnob(0, 0, true);
  }

  function updatePadFromPointer(event) {
    if (!padRect) return;
    const centerX = padRect.left + padRect.width / 2;
    const centerY = padRect.top + padRect.height / 2;
    const radius = Math.max(1, Math.min(padRect.width, padRect.height) / 2);
    const rawX = (event.clientX - centerX) / radius;
    const rawY = (event.clientY - centerY) / radius;
    const vec = stickVector(rawX, rawY);
    padVector = { x: vec.x, y: vec.y };
    setKnob(vec.knobX, vec.knobY, false);
    if (mode === 'ptz' && !ptzFailed) updatePadVector(padVector);
  }

  function padFrame(now) {
    padRaf = null;
    if (padPointerId === null || destroyed) return;
    const dt = Math.min(0.05, Math.max(0, (now - padLastFrame) / 1000));
    padLastFrame = now;
    if (mode !== 'ptz' && (padVector.x !== 0 || padVector.y !== 0) && dt > 0) {
      controls.virtualDrive(padVector.x, padVector.y, dt);
    }
    padRaf = requestAnimationFrame(padFrame);
  }

  function onPadPointerDown(event) {
    if (!event.isTrusted) return;
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    if (padPointerId !== null) return;
    event.preventDefault();
    padEl.focus({ preventScroll: true });
    padRect = padEl.getBoundingClientRect();
    padKnobHalf = knobEl.offsetWidth / 2 || 24;
    padPointerId = event.pointerId;
    try { padEl.setPointerCapture(event.pointerId); } catch { /* ignore */ }
    if (springTimer) {
      clearTimeout(springTimer);
      springTimer = null;
    }
    padEl.classList.remove('is-springing');
    padEl.classList.add('is-active');
    cancelManualInteraction();
    if (ptzMovingSent) stopPtzMotion();
    padVector = { x: 0, y: 0 };
    updatePadFromPointer(event);
    padLastFrame = performance.now();
    if (padRaf === null) padRaf = requestAnimationFrame(padFrame);
  }

  function onPadPointerMove(event) {
    if (!event.isTrusted || event.pointerId !== padPointerId) return;
    event.preventDefault();
    updatePadFromPointer(event);
  }

  function cancelPadInteraction() {
    if (padRaf !== null) {
      cancelAnimationFrame(padRaf);
      padRaf = null;
    }
    if (padPointerId !== null) {
      try { padEl.releasePointerCapture(padPointerId); } catch { /* ignore */ }
      padPointerId = null;
    }
    padVector = { x: 0, y: 0 };
    padEl.classList.remove('is-active');
    if (springTimer) {
      clearTimeout(springTimer);
      springTimer = null;
    }
    setKnob(0, 0, true);
  }

  function endPadInteraction(event) {
    if (event && (!event.isTrusted || event.pointerId !== padPointerId)) return;
    const pointerId = padPointerId;
    if (pointerId === null) return;
    if (event) {
      event.preventDefault();
      event.stopPropagation();
    }
    if (padRaf !== null) {
      cancelAnimationFrame(padRaf);
      padRaf = null;
    }
    padPointerId = null;
    try { padEl.releasePointerCapture(pointerId); } catch { /* ignore */ }
    padVector = { x: 0, y: 0 };
    padEl.classList.remove('is-active');
    padEl.classList.add('is-springing');
    setKnob(0, 0, false);
    if (springTimer) clearTimeout(springTimer);
    springTimer = setTimeout(() => {
      springTimer = null;
      if (!destroyed) padEl.classList.remove('is-springing');
    }, 200);
    stopPtzMotion();
  }

  function onPadKeyDown(event) {
    const key = event.key;
    const arrow = ARROW_ACTIONS[key] || null;
    const zoomAction = ZOOM_KEYS[key] || null;
    if (!arrow && !zoomAction && key !== '0') return;
    event.preventDefault();
    event.stopPropagation();
    if (mode === 'ptz' && !ptzFailed) {
      if (event.repeat) return;
      if (arrow) sendPtzPulse(arrow, null);
      else if (zoomAction) sendPtzPulse(zoomAction, actionButtons[zoomAction] || null);
      else stopPtzExplicit();
      return;
    }
    if (zoomAction === 'zoom-in') controls.zoomStep(1.25);
    else if (zoomAction === 'zoom-out') controls.zoomStep(1 / 1.25);
    else if (key === '0') controls.resetView();
    else if (arrow === 'left') controls.panBy(40, 0);
    else if (arrow === 'right') controls.panBy(-40, 0);
    else if (arrow === 'up') controls.panBy(0, 40);
    else if (arrow === 'down') controls.panBy(0, -40);
  }

  // ---------- listeners / lifecycle ----------
  function stopAllInteractions() {
    cancelPadInteraction();
    cancelManualInteraction();
    stopPtzMotion();
  }

  function onWindowBlur() {
    if (!open || suspended) return;
    cancelPadInteraction();
    cancelManualInteraction();
    stopPtzMotion();
  }

  function onVisibilityChange() {
    if (!document.hidden || !open || suspended) return;
    cancelPadInteraction();
    cancelManualInteraction();
    stopPtzMotion();
  }

  function attachGlobalListeners() {
    if (globalListenersAttached) return;
    globalListenersAttached = true;
    window.addEventListener('blur', onWindowBlur);
    document.addEventListener('visibilitychange', onVisibilityChange);
  }

  function detachGlobalListeners() {
    if (!globalListenersAttached) return;
    globalListenersAttached = false;
    window.removeEventListener('blur', onWindowBlur);
    document.removeEventListener('visibilitychange', onVisibilityChange);
  }

  function syncPanelA11y() {
    root.hidden = !open;
    const hiddenForA11y = !open || suspended;
    root.inert = hiddenForA11y;
    if (hiddenForA11y) root.setAttribute('aria-hidden', 'true');
    else root.removeAttribute('aria-hidden');
  }

  function setOpen(next) {
    const value = Boolean(next);
    if (value === open) return;
    open = value;
    if (open) {
      if (isAdmin && hasCameraId && !ptz.detected && !ptzFailed && !detectUnavailable) {
        detectTimedOut = false;
        detectStartedAt = performance.now();
      }
      attachGlobalListeners();
      resetPadVisual();
      syncPanelA11y();
      updateMode();
      if (!suspended) startDetectionIfNeeded();
      refreshView();
    } else {
      stopAllInteractions();
      stopDetectionPolling();
      flashStatus('');
      resetPadVisual();
      syncPanelA11y();
      updateMode();
    }
  }

  function setSuspended(next) {
    const value = Boolean(next);
    if (value === suspended) return;
    suspended = value;
    if (suspended) {
      if (open) suspendedAt = performance.now();
      stopAllInteractions();
      stopDetectionPolling();
      flashStatus('');
    } else {
      if (suspendedAt && detectStartedAt) {
        detectStartedAt += performance.now() - suspendedAt;
      }
      suspendedAt = 0;
      if (open && !destroyed) {
        syncPanelA11y();
        updateMode();
        if (isAdmin && hasCameraId && !ptz.detected && !ptzFailed && !detectUnavailable && !detectTimedOut) {
          startDetectionIfNeeded();
        }
        refreshView();
        return;
      }
    }
    syncPanelA11y();
  }

  function refreshExternalView() {
    refreshView();
  }

  function destroy() {
    if (destroyed) return;
    destroyed = true;
    cancelPadInteraction();
    cancelManualInteraction();
    pendingPadVector = null;
    lastSentVector = null;
    if (padTimer) {
      clearTimeout(padTimer);
      padTimer = null;
    }
    if (pulseTimer) {
      clearTimeout(pulseTimer);
      pulseTimer = null;
    }
    if (statusTimer) {
      clearTimeout(statusTimer);
      statusTimer = null;
    }
    stopPtzMotion();
    stopDetectionPolling();
    detachGlobalListeners();
    root.remove();
  }

  // Keep pointer/wheel/touch interactions inside the panel away from the stage viewport.
  root.addEventListener('pointerdown', (event) => event.stopPropagation());
  root.addEventListener('pointermove', (event) => event.stopPropagation());
  root.addEventListener('pointerup', (event) => event.stopPropagation());
  root.addEventListener('pointercancel', (event) => event.stopPropagation());
  root.addEventListener('click', (event) => event.stopPropagation());
  root.addEventListener('wheel', (event) => event.stopPropagation(), { passive: true });
  root.addEventListener('contextmenu', (event) => event.preventDefault());

  padEl.addEventListener('pointerdown', onPadPointerDown);
  padEl.addEventListener('pointermove', onPadPointerMove);
  padEl.addEventListener('pointerup', endPadInteraction);
  padEl.addEventListener('pointercancel', endPadInteraction);
  padEl.addEventListener('lostpointercapture', endPadInteraction);
  padEl.addEventListener('keydown', onPadKeyDown);

  controlsEl.addEventListener('pointerdown', onControlsPointerDown);
  controlsEl.addEventListener('pointerup', onControlsPointerEnd);
  controlsEl.addEventListener('pointercancel', onControlsPointerEnd);
  controlsEl.addEventListener('lostpointercapture', onControlsPointerEnd);
  controlsEl.addEventListener('click', onControlsClick);

  syncPanelA11y();
  updateMode();

  return {
    element: root,
    isOpen: () => open,
    setOpen,
    setSuspended,
    refreshView: refreshExternalView,
    destroy,
  };
}
