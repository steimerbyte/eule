// Shared per-camera push-to-talk controller (live single "Sprache" card + clean-stage dock).
// Audio is captured only while the PTT button is held, resampled to 16 kHz mono s16le
// by audio-worklet.js and streamed as 40 ms binary frames over the same-origin voice WS.
import { el, esc } from '../dom.js';
import { icon } from '../icons.js';
import { store } from '../store.js';

const MAX_BUFFERED_BYTES = 65536;
const STOP_GRACE_MS = 500;
const FLUSH_GRACE_MS = 80;
const DEFAULT_MAX_SECONDS = 60;

const TARGET_LABELS = { system: 'Systemlautsprecher', camera: 'Kamera-Lautsprecher' };
const TARGET_SHORT = { system: 'System', camera: 'Kamera' };

const SECURE_HINT = 'Mikrofonzugriff benötigt HTTPS (oder localhost). Eule ist aktuell über HTTP erreichbar.';
const SPEAKER_HINT = 'Der Systemlautsprecher ist der Lautsprecher des Eulen-Servers. Audio wird nur während des Drückens übertragen und nicht gespeichert.';
const FEEDBACK_HINT = 'Bei Wiedergabe über den Systemlautsprecher in der Nähe des Eulen-Servers kann es zu Rückkopplungen kommen.';
const SESSION_HINT = 'Gilt für diese Sitzung – Standard in den Kameraeinstellungen ändern.';

const WS_ERROR_MESSAGES = {
  forbidden: 'Keine Berechtigung für Sprachausgabe.',
  busy: 'Sprachausgabe ist gerade belegt.',
  unsupported: 'Sprachausgabe wird von dieser Kamera nicht unterstützt.',
  unavailable: 'Kamera ist offline oder Sprachausgabe nicht verfügbar.',
  invalid_output: 'Gewählte Ausgabe ist nicht verfügbar – bitte Systemlautsprecher wählen.',
  player_error: 'Wiedergabe über den Lautsprecher fehlgeschlagen.',
  unauthorized: 'Sitzung abgelaufen – bitte neu anmelden.',
  timeout: 'Zeitüberschreitung bei der Sprachausgabe.',
};

const CLOSE_ERROR_MESSAGES = {
  1008: 'Keine Berechtigung für Sprachausgabe.',
  4401: 'Sitzung abgelaufen – bitte neu anmelden.',
  4403: 'Keine Berechtigung für Sprachausgabe.',
  4409: 'Sprachausgabe ist gerade belegt.',
  4503: 'Sprachausgabe ist derzeit nicht verfügbar.',
};

let controlSeq = 0;
let activeHoldApi = null;

function microphoneSupport() {
  if (!window.isSecureContext) {
    return { ok: false, key: 'insecure-context', hint: SECURE_HINT };
  }
  if (!(navigator.mediaDevices?.getUserMedia && window.AudioContext && window.AudioWorkletNode)) {
    return {
      ok: false,
      key: 'unsupported-browser',
      hint: 'Sprachausgabe wird von diesem Browser nicht unterstützt (Mikrofon oder AudioWorklet nicht verfügbar).',
    };
  }
  return { ok: true, key: '', hint: '' };
}

function readVoice(camera) {
  const cameraVoice = camera?.voice && typeof camera.voice === 'object' ? camera.voice : null;
  const voiceState = camera?.state?.voice && typeof camera.state.voice === 'object' ? camera.state.voice : null;
  return { cameraVoice, voiceState };
}

function clampMaxSeconds(value) {
  const seconds = Number(value);
  if (!Number.isFinite(seconds) || seconds <= 0) return DEFAULT_MAX_SECONDS;
  return Math.min(Math.max(Math.floor(seconds), 1), DEFAULT_MAX_SECONDS);
}

function socketUrlFor(cameraId) {
  const scheme = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${scheme}//${window.location.host}/api/v1/cameras/${encodeURIComponent(cameraId)}/voice/stream`;
}

function micErrorInfo(err) {
  const name = err?.name || '';
  if (name === 'NotAllowedError' || name === 'PermissionDeniedError' || name === 'SecurityError') {
    return { key: 'mic-denied', message: 'Mikrofonzugriff verweigert – erlaube den Zugriff in den Browser-Einstellungen.' };
  }
  if (name === 'NotFoundError' || name === 'DevicesNotFoundError') {
    return { key: 'mic-not-found', message: 'Kein Mikrofon gefunden.' };
  }
  if (name === 'NotReadableError' || name === 'TrackStartError') {
    return { key: 'mic-busy', message: 'Mikrofon ist nicht verfügbar oder belegt.' };
  }
  return { key: 'mic-error', message: 'Mikrofon konnte nicht gestartet werden.' };
}

export function createVoiceControl({
  camera: initialCamera,
  variant = 'card',
  isAdmin = false,
  csrfToken = '',
  onChange = null,
} = {}) {
  const uid = `voice-${++controlSeq}`;
  const isDock = variant === 'dock';

  let cameraData = initialCamera || {};
  let voiceState = null;
  let camSpeaker = {};
  let sysSpeaker = {};
  let selectedOutput = 'system';
  let userSelectedOutput = null;
  let fallbackHint = '';
  let state = 'idle';
  let errorKey = '';
  let errorMessage = '';
  let suspended = false;
  let destroyed = false;
  let support = { ok: true, key: '', hint: '' };
  let hold = null;
  let activeSession = null;
  let countdownRemaining = null;
  let optionsSig = '';
  let lastButtonHtml = '';

  const root = el(`
    <div class="voice-control voice-control--${isDock ? 'dock' : 'card'}" data-voice-control data-voice-state="idle" data-voice-output="system" data-voice-detected="false" data-voice-error="" hidden>
      <div class="voice-output-row">
        ${isDock ? '' : `<label class="voice-output-label" for="${uid}-output">Ausgabe</label>`}
        <select class="select voice-output-select" id="${uid}-output" data-voice-output-select aria-label="Ausgabe"></select>
      </div>
      <div class="voice-output-note" id="${uid}-note" data-voice-output-note hidden></div>
      <button type="button" class="voice-ptt-btn" data-voice-ptt aria-describedby="${uid}-error ${uid}-note ${uid}-support}">
        ${icon('mic')}<span class="voice-ptt-label">Halten zum Sprechen</span>
      </button>
      <div class="voice-status" data-voice-status role="status" aria-live="polite">Bereit</div>
      <div class="voice-error" id="${uid}-error" data-voice-error-box role="alert" hidden></div>
      <div class="voice-support-hint" id="${uid}-support" data-voice-support-hint hidden></div>
      ${isDock ? '' : `
      <div class="voice-hints">
        <p class="voice-hint">${esc(SPEAKER_HINT)}</p>
        <p class="voice-hint" data-voice-feedback-hint>${esc(FEEDBACK_HINT)}</p>
        <p class="voice-hint">${esc(SESSION_HINT)}</p>
      </div>`}
    </div>`);

  const outputSelect = root.querySelector('[data-voice-output-select]');
  const outputNote = root.querySelector('[data-voice-output-note]');
  const button = root.querySelector('[data-voice-ptt]');
  const statusEl = root.querySelector('[data-voice-status]');
  const errorEl = root.querySelector('[data-voice-error-box]');
  const supportEl = root.querySelector('[data-voice-support-hint]');
  const feedbackHintEl = root.querySelector('[data-voice-feedback-hint]');

  function notifyChange() {
    if (typeof onChange !== 'function') return;
    try { onChange({ state, output: selectedOutput, error: errorKey }); } catch { /* ignore */ }
  }

  function isBusy() {
    return Boolean(hold) || ['requesting', 'connecting', 'talking', 'stopping'].includes(state);
  }

  function setState(next) {
    state = next;
  }

  function clearError() {
    errorKey = '';
    errorMessage = '';
  }

  function isCurrent(session) {
    return Boolean(session) && activeSession === session && !session.cleaned && !destroyed;
  }

  function unavailableFallback() {
    return camSpeaker?.detected === true
      ? 'Kamera-Lautsprecher nicht verfügbar – Systemlautsprecher wird verwendet.'
      : 'Kamera-Lautsprecher nicht erkannt – Systemlautsprecher wird verwendet.';
  }

  function resolveSelection() {
    const available = camSpeaker?.available === true;
    const storedDefault = readVoice(cameraData).cameraVoice?.output === 'camera' ? 'camera' : 'system';
    if (userSelectedOutput === 'camera' && !available) userSelectedOutput = null;
    if (userSelectedOutput === null) {
      if (storedDefault === 'camera' && !available) {
        selectedOutput = 'system';
        fallbackHint = unavailableFallback();
      } else {
        selectedOutput = storedDefault;
        fallbackHint = '';
      }
    } else {
      selectedOutput = userSelectedOutput === 'camera' && available ? 'camera' : 'system';
      fallbackHint = '';
    }
  }

  function canStart() {
    if (!isAdmin || !voiceState || suspended || !support.ok) return false;
    if (selectedOutput === 'system') return sysSpeaker?.available !== false;
    if (selectedOutput === 'camera') return camSpeaker?.available === true;
    return false;
  }

  function rebuildOptions() {
    const available = camSpeaker?.available === true;
    const detected = camSpeaker?.detected === true;
    const reason = typeof camSpeaker?.reason === 'string' ? camSpeaker.reason : '';
    const cameraLabel = available
      ? 'Lautsprecher der Kamera'
      : (detected ? 'Lautsprecher der Kamera (nicht verfügbar)' : 'Lautsprecher der Kamera (nicht erkannt)');
    const sig = `${available}|${detected}|${reason}|${cameraLabel}`;
    if (sig !== optionsSig) {
      optionsSig = sig;
      outputSelect.innerHTML = `
        <option value="system">Systemlautsprecher (Server)</option>
        <option value="camera"${available ? '' : ' disabled'} title="${esc(reason || cameraLabel)}">${esc(cameraLabel)}</option>`;
      outputSelect.title = available ? '' : (reason || cameraLabel);
    }
    if (outputSelect.value !== selectedOutput) outputSelect.value = selectedOutput;
  }

  function render() {
    if (destroyed) return;
    const visible = Boolean(isAdmin && (voiceState || isBusy()));
    root.hidden = !visible;
    if (!visible) return;
    const busy = isBusy();
    const camAvailable = camSpeaker?.available === true;
    const detected = camSpeaker?.detected === true;
    const target = TARGET_LABELS[selectedOutput] || TARGET_LABELS.system;
    const shortTarget = TARGET_SHORT[selectedOutput] || TARGET_SHORT.system;

    root.dataset.voiceState = state;
    root.dataset.voiceOutput = selectedOutput;
    root.dataset.voiceDetected = String(detected);
    root.dataset.voiceError = state === 'error' ? (errorKey || 'error') : (support.ok ? '' : support.key);

    let noteText = '';
    if (selectedOutput === 'system' && voiceState && sysSpeaker?.available === false) {
      noteText = `Systemlautsprecher nicht verfügbar${sysSpeaker?.reason ? `: ${sysSpeaker.reason}` : '.'}`;
    } else if (!camAvailable) {
      const reason = typeof camSpeaker?.reason === 'string' ? camSpeaker.reason : '';
      noteText = reason || (detected ? 'Kamera-Lautsprecher erkannt, Wiedergabe ist nicht verfügbar.' : 'Kein Kamera-Lautsprecher erkannt.');
    }
    if (fallbackHint) noteText = noteText ? `${noteText} ${fallbackHint}` : fallbackHint;
    if (noteText) {
      outputNote.textContent = noteText;
      outputNote.hidden = false;
    } else {
      outputNote.textContent = '';
      outputNote.hidden = true;
    }
    outputSelect.disabled = busy || suspended;
    if (outputSelect.value !== selectedOutput) outputSelect.value = selectedOutput;

    let buttonLabel = 'Halten zum Sprechen';
    if (state === 'talking') buttonLabel = `Spricht zu ${target}`;
    else if (state === 'stopping') buttonLabel = 'Beende …';
    const ariaLabel = state === 'talking'
      ? `Spricht zu ${target} – loslassen zum Beenden`
      : 'Halten zum Sprechen – loslassen beendet die Übertragung';
    button.setAttribute('aria-label', ariaLabel);
    button.title = ariaLabel;
    const iconName = (!support.ok || state === 'error') ? 'micOff' : 'mic';
    const buttonHtml = `${icon(iconName)}<span class="voice-ptt-label">${esc(buttonLabel)}</span>`;
    if (lastButtonHtml !== buttonHtml) {
      lastButtonHtml = buttonHtml;
      button.innerHTML = buttonHtml;
    }
    button.classList.toggle('is-talking', state === 'talking');
    button.classList.toggle('is-busy', state === 'requesting' || state === 'connecting' || state === 'stopping');
    button.disabled = !busy && !canStart();

    let statusText;
    if (!support.ok) statusText = 'Nicht verfügbar';
    else if (state === 'requesting') statusText = 'Mikrofon wird angefordert …';
    else if (state === 'connecting') statusText = 'Verbinde …';
    else if (state === 'talking') {
      if (isDock) {
        if (countdownRemaining != null) statusText = countdownRemaining === 10 ? 'Noch 10 Sekunden' : `Noch ${countdownRemaining} s`;
        else statusText = `Spricht (${shortTarget})`;
      } else {
        statusText = `Spricht zu ${target}`;
        if (countdownRemaining != null) statusText += countdownRemaining === 10 ? ' · Noch 10 Sekunden' : ` · Noch ${countdownRemaining} s`;
      }
    } else if (state === 'stopping') statusText = 'Beende …';
    else if (state === 'error') statusText = 'Nicht bereit';
    else if (!canStart()) statusText = 'Nicht verfügbar';
    else statusText = 'Bereit';
    if (statusEl.textContent !== statusText) statusEl.textContent = statusText;

    if (state === 'error' && errorMessage) {
      if (errorEl.textContent !== errorMessage) errorEl.textContent = errorMessage;
      errorEl.hidden = false;
    } else {
      errorEl.textContent = '';
      errorEl.hidden = true;
    }

    if (!support.ok) {
      if (supportEl.textContent !== support.hint) supportEl.textContent = support.hint;
      supportEl.hidden = false;
    } else {
      supportEl.textContent = '';
      supportEl.hidden = true;
    }

    if (feedbackHintEl) feedbackHintEl.hidden = !(selectedOutput === 'system' && voiceState);
  }

  function sendAudioFrame(session, buffer) {
    const ws = session.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN || !session.ready) return;
    if (ws.bufferedAmount > MAX_BUFFERED_BYTES) return;
    try { ws.send(buffer); } catch { /* close handler surfaces the failure */ }
  }

  function sendStopFrame(session) {
    const ws = session.ws;
    if (ws && ws.readyState === WebSocket.OPEN) {
      try { ws.send(JSON.stringify({ type: 'stop' })); } catch { /* ignore */ }
    }
  }

  function releaseMedia(session) {
    if (!session) return;
    for (const track of session.tracks || []) {
      try { track.stop(); } catch { /* ignore */ }
    }
    session.tracks = [];
    if (session.stream) {
      try { for (const track of session.stream.getTracks()) track.stop(); } catch { /* ignore */ }
      session.stream = null;
    }
    if (session.source) {
      try { session.source.disconnect(); } catch { /* ignore */ }
      session.source = null;
    }
    if (session.node) {
      try { session.node.port.postMessage({ type: 'stop' }); } catch { /* ignore */ }
      try { session.node.disconnect(); } catch { /* ignore */ }
      session.node = null;
    }
    if (session.gain) {
      try { session.gain.disconnect(); } catch { /* ignore */ }
      session.gain = null;
    }
    if (session.context) {
      const ctx = session.context;
      session.context = null;
      if (ctx.state !== 'closed') {
        try {
          const closing = ctx.close();
          session.contextClose = closing && typeof closing.then === 'function' ? closing.catch(() => {}) : null;
        } catch { /* ignore */ }
      }
    }
  }

  function cleanupSession(session) {
    if (!session || session.cleaned) return;
    session.cleaned = true;
    clearInterval(session.countdownTimer);
    session.countdownTimer = null;
    clearTimeout(session.stoppedTimer);
    session.stoppedTimer = null;
    const resolveStopped = session.stoppedResolve;
    session.stoppedResolve = null;
    const resolveFlush = session.flushResolve;
    session.flushResolve = null;
    releaseMedia(session);
    const ws = session.ws;
    session.ws = null;
    if (ws && ws.readyState === WebSocket.OPEN) {
      try { ws.close(1000, 'done'); } catch { /* ignore */ }
    }
    if (activeSession === session) activeSession = null;
    try { resolveStopped?.(); } catch { /* ignore */ }
    try { resolveFlush?.(); } catch { /* ignore */ }
  }

  function finishSession(session) {
    if (hold && hold.session === session) hold = null;
    if (activeHoldApi === api) activeHoldApi = null;
    cleanupSession(session);
    countdownRemaining = null;
    resolveSelection();
    rebuildOptions();
  }

  function failSession(session, message, key) {
    if (!session || session.cleaned) return;
    const current = isCurrent(session);
    if (hold && hold.session === session) hold = null;
    if (activeHoldApi === api) activeHoldApi = null;
    cleanupSession(session);
    if (!current) return;
    countdownRemaining = null;
    errorKey = key || 'error';
    errorMessage = message || 'Sprachausgabe fehlgeschlagen.';
    setState('error');
    render();
    notifyChange();
  }

  function handleServerError(session, payload) {
    const rawCode = typeof payload.code === 'string' ? payload.code.trim().toLowerCase() : '';
    if (rawCode === 'invalid_output') {
      userSelectedOutput = null;
      selectedOutput = 'system';
      fallbackHint = WS_ERROR_MESSAGES.invalid_output;
      rebuildOptions();
    }
    const message = WS_ERROR_MESSAGES[rawCode] || 'Sprachausgabe fehlgeschlagen.';
    failSession(session, message, rawCode || 'error');
  }

  function flushWorklet(session) {
    return new Promise((resolve) => {
      if (!session.node || session.cleaned) {
        resolve();
        return;
      }
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        if (session.flushResolve === finish) session.flushResolve = null;
        resolve();
      };
      const timer = setTimeout(finish, FLUSH_GRACE_MS);
      session.flushResolve = finish;
      try { session.node.port.postMessage({ type: 'flush' }); } catch { finish(); }
    });
  }

  function startCountdown(session) {
    clearInterval(session.countdownTimer);
    const tick = () => {
      if (session.cleaned || session.stopInitiated || session.releasing || !isCurrent(session)) return;
      const msLeft = session.deadline - Date.now();
      if (msLeft <= 0) {
        countdownRemaining = 0;
        requestStop(session, 'timeout');
        return;
      }
      const remaining = Math.max(1, Math.ceil(msLeft / 1000));
      session.remaining = remaining;
      const display = remaining <= 10 ? remaining : null;
      if (display !== countdownRemaining) {
        countdownRemaining = display;
        render();
      }
    };
    tick();
    session.countdownTimer = setInterval(tick, 200);
  }

  function requestStop(session, reason = '') {
    if (!session || session.cleaned || session.stopInitiated) return;
    session.stopInitiated = true;
    session.stopReason = reason;
    session.releasing = true;
    clearInterval(session.countdownTimer);
    session.countdownTimer = null;
    if (hold && hold.session === session) hold = null;
    if (activeHoldApi === api) activeHoldApi = null;
    if (state === 'talking' || state === 'stopping') setState('stopping');
    render();
    (async () => {
      if (session.node) await flushWorklet(session);
      if (session.cleaned) return;
      releaseMedia(session);
      if (session.contextClose) {
        try { await session.contextClose; } catch { /* ignore */ }
      }
      if (session.cleaned) return;
      const stopped = new Promise((resolve) => {
        session.stoppedResolve = resolve;
        session.stoppedTimer = setTimeout(resolve, STOP_GRACE_MS);
      });
      sendStopFrame(session);
      await stopped;
      if (session.cleaned) return;
      const timedOut = reason === 'timeout';
      const maxSeconds = session.maxSeconds || DEFAULT_MAX_SECONDS;
      finishSession(session);
      if (timedOut) {
        errorKey = 'timeout';
        errorMessage = `Maximale Sprechdauer erreicht (${maxSeconds} s).`;
        setState('error');
      } else {
        clearError();
        setState('idle');
      }
      render();
      notifyChange();
    })();
  }

  function setupAudio(session, readyInfo) {
    (async () => {
      try {
        const context = new window.AudioContext();
        session.context = context;
        if (context.state === 'suspended') {
          try { await context.resume(); } catch { /* ignore */ }
        }
        const workletUrl = new URL('../audio-worklet.js', import.meta.url).href;
        await context.audioWorklet.addModule(workletUrl);
        if (session.cleaned || !isCurrent(session) || session.releasing || !hold || !hold.active || hold.session !== session) {
          if (!session.cleaned) {
            cleanupSession(session);
            if (hold && hold.session === session) hold = null;
            if (activeHoldApi === api) activeHoldApi = null;
            if (state === 'connecting') {
              setState('idle');
              render();
              notifyChange();
            }
          }
          return;
        }
        const source = context.createMediaStreamSource(session.stream);
        const node = new window.AudioWorkletNode(context, 'eule-pcm-s16le-16k', {
          numberOfInputs: 1,
          numberOfOutputs: 1,
          channelCount: 1,
          channelCountMode: 'explicit',
          outputChannelCount: [1],
        });
        const gain = context.createGain();
        gain.gain.value = 0;
        source.connect(node);
        node.connect(gain);
        gain.connect(context.destination);
        session.source = source;
        session.node = node;
        session.gain = gain;
        node.port.onmessage = (event) => {
          const data = event.data;
          if (data instanceof ArrayBuffer) {
            if (!session.releasing && !session.stopInitiated && !session.cleaned) sendAudioFrame(session, data);
          } else if (data && data.type === 'flush-frame') {
            if (!session.cleaned) sendAudioFrame(session, data.buffer);
          } else if (data && data.type === 'flushed') {
            session.flushResolve?.();
          }
        };
        session.maxSeconds = clampMaxSeconds(readyInfo.max_seconds);
        session.deadline = Date.now() + session.maxSeconds * 1000;
        session.remaining = session.maxSeconds;
        countdownRemaining = null;
        setState('talking');
        render();
        notifyChange();
        startCountdown(session);
      } catch {
        if (!session.cleaned) failSession(session, 'Audioaufnahme konnte nicht gestartet werden.', 'audio-error');
      }
    })();
  }

  function attachSocket(session, ws) {
    ws.addEventListener('open', () => {
      if (session.cleaned || !isCurrent(session)) {
        try { ws.close(1000, 'done'); } catch { /* ignore */ }
        return;
      }
      if (session.releasing) return;
      const startMessage = {
        type: 'start',
        output: session.output,
        csrf_token: session.csrf || '',
      };
      try { ws.send(JSON.stringify(startMessage)); } catch {
        failSession(session, 'Verbindung zur Sprachausgabe fehlgeschlagen.', 'ws-error');
      }
    });
    ws.addEventListener('message', (event) => {
      if (session.cleaned || !isCurrent(session) || typeof event.data !== 'string') return;
      let payload;
      try { payload = JSON.parse(event.data); } catch { return; }
      if (!payload || typeof payload !== 'object') return;
      if (payload.type === 'ready') {
        if (session.ready) return;
        session.ready = true;
        session.readyInfo = payload;
        if (session.releasing || !hold || !hold.active || hold.session !== session) {
          requestStop(session, '');
          return;
        }
        setupAudio(session, payload);
      } else if (payload.type === 'error') {
        handleServerError(session, payload);
      } else if (payload.type === 'stopped') {
        session.stoppedResolve?.();
      }
    });
    ws.addEventListener('close', (event) => {
      if (session.cleaned || !isCurrent(session)) return;
      if (!session.ready) {
        const mapped = CLOSE_ERROR_MESSAGES[event.code];
        failSession(
          session,
          mapped || 'Verbindung zur Sprachausgabe fehlgeschlagen.',
          mapped ? `close-${event.code}` : 'ws-close',
        );
      } else {
        failSession(session, 'Verbindung zur Sprachausgabe unterbrochen.', 'ws-closed');
      }
    });
  }

  async function startSession() {
    if (!hold || !hold.active) return;
    clearError();
    setState('requesting');
    render();
    const session = {
      cameraId: cameraData?.id,
      output: selectedOutput,
      csrf: csrfToken || store.state.csrfToken || '',
      stream: null,
      tracks: [],
      context: null,
      source: null,
      node: null,
      gain: null,
      ws: null,
      ready: false,
      readyInfo: null,
      releasing: false,
      stopInitiated: false,
      cancelRequested: false,
      cleaned: false,
      stoppedResolve: null,
      stoppedTimer: null,
      flushResolve: null,
      countdownTimer: null,
      maxSeconds: DEFAULT_MAX_SECONDS,
      deadline: 0,
      remaining: 0,
    };
    activeSession = session;
    if (hold) hold.session = session;
    let stream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          channelCount: { ideal: 1 },
          sampleRate: { ideal: 48000 },
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
        },
      });
    } catch (err) {
      if (session.cleaned) return;
      const info = micErrorInfo(err);
      failSession(session, info.message, info.key);
      return;
    }
    if (session.cleaned || session.cancelRequested || !hold || !hold.active || hold.session !== session || !isCurrent(session)) {
      for (const track of stream.getTracks()) {
        try { track.stop(); } catch { /* ignore */ }
      }
      cleanupSession(session);
      if (hold && hold.session === session) hold = null;
      if (state === 'requesting') {
        setState('idle');
        render();
        notifyChange();
      }
      return;
    }
    session.stream = stream;
    session.tracks = typeof stream.getAudioTracks === 'function' ? stream.getAudioTracks() : stream.getTracks();
    setState('connecting');
    render();
    let ws;
    try {
      ws = new WebSocket(socketUrlFor(session.cameraId));
    } catch {
      failSession(session, 'Verbindung zur Sprachausgabe fehlgeschlagen.', 'ws-error');
      return;
    }
    session.ws = ws;
    attachSocket(session, ws);
  }

  function beginHold(source, event) {
    if (destroyed || suspended || hold || isBusy() || !canStart()) return;
    if (activeHoldApi && activeHoldApi !== api) {
      try { activeHoldApi.cancelHold?.(); } catch { /* ignore */ }
    }
    activeHoldApi = api;
    clearError();
    hold = {
      source,
      pointerId: source === 'pointer' ? (event?.pointerId ?? null) : null,
      active: true,
      session: null,
    };
    startSession();
  }

  function endHold(source) {
    if (!hold || hold.source !== source) return;
    const currentHold = hold;
    const session = currentHold.session;
    if (currentHold.pointerId != null) {
      try { button.releasePointerCapture(currentHold.pointerId); } catch { /* ignore */ }
    }
    hold = null;
    if (!session) {
      if (state === 'requesting' || state === 'connecting' || state === 'talking') setState('idle');
      render();
      return;
    }
    if (session.cleaned) return;
    if (state === 'requesting') {
      session.cancelRequested = true;
      if (activeHoldApi === api) activeHoldApi = null;
      setState('idle');
      render();
      notifyChange();
      return;
    }
    if (state === 'connecting') {
      if (activeHoldApi === api) activeHoldApi = null;
      cleanupSession(session);
      setState('idle');
      render();
      notifyChange();
      return;
    }
    if (state === 'talking') {
      requestStop(session, '');
    }
  }

  function cancelHoldImmediate() {
    if (!hold) return;
    const currentHold = hold;
    const session = currentHold.session;
    if (currentHold.pointerId != null) {
      try { button.releasePointerCapture(currentHold.pointerId); } catch { /* ignore */ }
    }
    hold = null;
    if (activeHoldApi === api) activeHoldApi = null;
    if (session && !session.cleaned) cleanupSession(session);
    countdownRemaining = null;
    if (state !== 'error') {
      setState('idle');
      resolveSelection();
      rebuildOptions();
      render();
      notifyChange();
    } else {
      render();
    }
  }

  function update(nextCamera) {
    if (destroyed) return;
    if (nextCamera) cameraData = nextCamera;
    const info = readVoice(cameraData);
    voiceState = info.voiceState;
    camSpeaker = voiceState?.camera_speaker && typeof voiceState.camera_speaker === 'object'
      ? voiceState.camera_speaker
      : {};
    sysSpeaker = voiceState?.system_speaker && typeof voiceState.system_speaker === 'object'
      ? voiceState.system_speaker
      : {};
    support = microphoneSupport();
    if (!isBusy()) resolveSelection();
    rebuildOptions();
    render();
  }

  function setSuspended(next) {
    const value = Boolean(next);
    if (suspended === value) return;
    suspended = value;
    if (suspended) cancelHoldImmediate();
    render();
  }

  function onWindowBlur() {
    cancelHoldImmediate();
  }

  function onVisibilityChange() {
    if (document.hidden) cancelHoldImmediate();
  }

  function onPageHide() {
    cancelHoldImmediate();
  }

  function destroy() {
    if (destroyed) return;
    destroyed = true;
    cancelHoldImmediate();
    if (activeSession) cleanupSession(activeSession);
    window.removeEventListener('blur', onWindowBlur);
    document.removeEventListener('visibilitychange', onVisibilityChange);
    window.removeEventListener('pagehide', onPageHide);
    if (activeHoldApi === api) activeHoldApi = null;
    root.remove();
  }

  button.addEventListener('pointerdown', (event) => {
    if (!event.isTrusted) return;
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    if (event.pointerType !== 'mouse' && event.button !== 0) return;
    if (!canStart() || hold || isBusy()) return;
    event.preventDefault();
    try { button.setPointerCapture(event.pointerId); } catch { /* ignore */ }
    try { button.focus({ preventScroll: true }); } catch { /* ignore */ }
    beginHold('pointer', event);
  });
  button.addEventListener('pointerup', (event) => {
    if (!event.isTrusted) return;
    if (hold && hold.source === 'pointer') {
      event.preventDefault();
      endHold('pointer');
    }
  });
  button.addEventListener('pointercancel', (event) => {
    if (!event.isTrusted) return;
    if (hold && hold.source === 'pointer') endHold('pointer');
  });
  button.addEventListener('lostpointercapture', (event) => {
    if (hold && hold.source === 'pointer' && (hold.pointerId == null || event.pointerId === hold.pointerId)) {
      endHold('pointer');
    }
  });
  button.addEventListener('contextmenu', (event) => event.preventDefault());
  button.addEventListener('click', (event) => {
    event.preventDefault();
    event.stopPropagation();
  });
  button.addEventListener('keydown', (event) => {
    if (!event.isTrusted) return;
    if (event.key !== ' ' && event.key !== 'Spacebar' && event.key !== 'Enter') return;
    if (event.repeat) {
      if (hold && hold.source === 'keyboard') event.preventDefault();
      return;
    }
    if (hold) return;
    event.preventDefault();
    if (!canStart() || isBusy()) return;
    beginHold('keyboard', event);
  });
  button.addEventListener('keyup', (event) => {
    if (!event.isTrusted) return;
    if (event.key !== ' ' && event.key !== 'Spacebar' && event.key !== 'Enter') return;
    if (hold && hold.source === 'keyboard') {
      event.preventDefault();
      endHold('keyboard');
    }
  });
  button.addEventListener('blur', () => {
    if (hold) cancelHoldImmediate();
  });

  outputSelect.addEventListener('change', () => {
    const value = outputSelect.value === 'camera' ? 'camera' : 'system';
    if (value === 'camera' && camSpeaker?.available !== true) {
      outputSelect.value = selectedOutput;
      return;
    }
    userSelectedOutput = value;
    selectedOutput = value;
    fallbackHint = '';
    clearError();
    if (state === 'error') setState('idle');
    render();
    notifyChange();
  });

  window.addEventListener('blur', onWindowBlur);
  document.addEventListener('visibilitychange', onVisibilityChange);
  window.addEventListener('pagehide', onPageHide);

  const api = {
    element: root,
    update,
    destroy,
    setSuspended,
    cancelHold: cancelHoldImmediate,
  };

  update(initialCamera);
  return api;
}
