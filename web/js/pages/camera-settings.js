// Camera settings page (/cameras/:id/:tab): schema-driven forms, sticky save/discard,
// dirty guard, validation, mask editor, schedule editor, notifications, upload, actions.
import { el, esc, setBusy, errorStateHtml } from '../dom.js';
import { icon } from '../icons.js';
import { api, ApiError } from '../api.js';
import { setNavigationGuard, navigate } from '../router.js';
import { confirmDialog } from '../dialog.js';
import { toastSuccess, toastError, toastInfo } from '../toast.js';
import { fmtRelative } from '../format.js';
import { createMaskEditor } from '../islands/mask-editor.js';
import { createScheduleEditor, DAY_KEYS } from '../islands/schedule-editor.js';
import { createNotificationsForm } from '../islands/notifications-form.js';

const TABS = [
  { id: 'general', label: 'Allgemein', icon: 'settings' },
  { id: 'streaming', label: 'Streaming', icon: 'video' },
  { id: 'overlay', label: 'Overlay', icon: 'layers' },
  { id: 'ptz', label: 'PTZ', icon: 'joystick' },
  { id: 'voice', label: 'Sprache', icon: 'mic' },
  { id: 'motion', label: 'Bewegung', icon: 'activity' },
  { id: 'pictures', label: 'Standbilder', icon: 'image' },
  { id: 'movies', label: 'Videos', icon: 'film' },
  { id: 'timelapse', label: 'Timelapse', icon: 'timer' },
  { id: 'schedule', label: 'Zeitplan', icon: 'calendar' },
  { id: 'notifications', label: 'Benachrichtigungen', icon: 'bell' },
  { id: 'upload', label: 'Speicher & Upload', icon: 'cloudUpload' },
  { id: 'actions', label: 'Aktionen & Erweitert', icon: 'zap' },
];

const SET_FLAGS = ['source_password_set'];

// Numeric fields from CameraConfig (hub-core camera modules); HTML form values are strings.
const NUMERIC_CAMERA_FIELDS = [
  'framerate', 'rotation',
  'streaming.framerate', 'streaming.quality', 'streaming.resize_percent',
  'overlay.scale',
  'pictures.interval_seconds', 'pictures.quality', 'pictures.preserve_days',
  'pictures.pre_capture_frames', 'pictures.post_capture_frames',
  'movies.quality', 'movies.max_length_seconds', 'movies.preserve_days',
  'timelapse.interval_seconds', 'timelapse.fps', 'timelapse.preserve_days',
  'motion.threshold_percent', 'motion.pixel_diff_threshold', 'motion.noise_level',
  'motion.light_switch_percent', 'motion.threshold_maximum',
  'motion.minimum_motion_frames', 'motion.event_gap_seconds',
  'motion.min_interval_seconds', 'motion.max_per_minute',
  'motion.mask_cols', 'motion.mask_rows',
  'notifications.email.smtp_port',
  'upload.port',
];

function coerceCameraNumbers(target) {
  for (const path of NUMERIC_CAMERA_FIELDS) {
    const parts = path.split('.');
    let parent = target;
    for (let i = 0; i < parts.length - 1 && parent; i += 1) {
      parent = parent[parts[i]];
      if (!parent || typeof parent !== 'object') parent = null;
    }
    if (!parent) continue;
    const key = parts[parts.length - 1];
    const raw = parent[key];
    if (typeof raw === 'string' && raw.trim() !== '') {
      const parsed = Number(raw);
      if (Number.isFinite(parsed)) parent[key] = parsed;
    }
  }
  if (Array.isArray(target.motion?.mask_cells)) {
    target.motion.mask_cells = target.motion.mask_cells
      .map((cell) => (typeof cell === 'string' && cell.trim() !== '' ? Number(cell) : cell))
      .filter((cell) => Number.isInteger(cell));
  }
  return target;
}

function deepClone(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function stripFlags(obj) {
  if (Array.isArray(obj)) {
    obj.forEach((item) => stripFlags(item));
    return obj;
  }
  if (obj && typeof obj === 'object') {
    for (const key of Object.keys(obj)) {
      if (key.endsWith('_set') || SET_FLAGS.includes(key)) delete obj[key];
      else stripFlags(obj[key]);
    }
  }
  return obj;
}

function normalizeCamera(raw) {
  const cam = deepClone(raw || {});
  cam.name = cam.name ?? '';
  cam.type = cam.type || cam.type_ || 'local';
  cam.enabled = cam.enabled !== false;
  cam.admin_only = Boolean(cam.admin_only);
  cam.device = cam.device ?? '/dev/video0';
  cam.resolution = cam.resolution || '1280x720';
  cam.framerate = cam.framerate ?? 15;
  cam.rotation = Number(cam.rotation) || 0;
  cam.source_url = cam.source_url ?? '';
  cam.source_username = cam.source_username ?? '';
  cam.source_extra = cam.source_extra ?? '';
  cam.extra_motion_options = cam.extra_motion_options ?? '';
  cam.streaming = { enabled: true, framerate: 15, quality: 75, resize_percent: 100, motion_optimized: true, ...(cam.streaming || {}) };
  cam.overlay = { left: '', right: '%Y-%m-%d %H:%M:%S', scale: 1, ...(cam.overlay || {}) };
  cam.ptz = { enabled: true, device_url: '', profile_token: '', username: '', ...(cam.ptz || {}) };
  // Only normalize voice when the backend exposes the config group (old backends reject unknown PUT fields).
  if (cam.voice && typeof cam.voice === 'object') {
    cam.voice = { ...cam.voice, output: cam.voice.output === 'camera' ? 'camera' : 'system' };
  }
  cam.pictures = {
    enabled: true, mode: 'motion-triggered', interval_seconds: 60, quality: 85,
    filename_template: '%Y-%m-%d/%H-%M-%S', preserve_days: 0, manual_snapshot: true,
    pre_capture_frames: 0, post_capture_frames: 0, ...(cam.pictures || {}),
  };
  cam.movies = {
    enabled: false, mode: 'motion-triggered', quality: 75, codec: 'libx264',
    max_length_seconds: 60, filename_template: '%Y-%m-%d/%H-%M-%S', preserve_days: 0,
    passthrough: false, ...(cam.movies || {}),
  };
  cam.timelapse = { enabled: false, interval_seconds: 60, fps: 15, preserve_days: 0, ...(cam.timelapse || {}) };
  cam.motion = {
    enabled: true, threshold_percent: 2.0, pixel_diff_threshold: 25, noise_level: 0,
    light_switch_percent: 0, despeckle: true, threshold_tune: false, noise_tune: false,
    threshold_maximum: 100, minimum_motion_frames: 1, event_gap_seconds: 10,
    min_interval_seconds: 5, max_per_minute: 30, mask_enabled: false,
    mask_cols: 32, mask_rows: 18, mask_cells: [], show_changes: false,
    locate_motion: true, create_debug_media: false, ...(cam.motion || {}),
  };
  if (!Array.isArray(cam.motion.mask_cells)) cam.motion.mask_cells = [];
  cam.motion.mask_cols = 32;
  cam.motion.mask_rows = 18;
  const defaultDays = () => ({ mon: [], tue: [], wed: [], thu: [], fri: [], sat: [], sun: [] });
  cam.schedule = { enabled: false, mode: 'during', days: defaultDays(), ...(cam.schedule || {}) };
  cam.schedule.days = { ...defaultDays(), ...(cam.schedule.days || {}) };
  const n = cam.notifications || {};
  cam.notifications = {
    webhook: { enabled: false, url: '', method: 'POST', body_type: 'json', body_template: '', verify_tls: true, ...(n.webhook || {}) },
    shell: { enabled: false, event_start: '', event_end: '', picture_save: '', movie_end: '', ...(n.shell || {}) },
    email: { enabled: false, smtp_host: '', smtp_port: 587, tls: 'starttls', username: '', verify_tls: true, from: '', to: '', subject: 'Motion detected: {camera}', attach_picture: true, ...(n.email || {}) },
    telegram: { enabled: false, bot_token: '', chat_id: '', thread_id: '', text_first: true, send_movies: false, ...(n.telegram || {}) },
  };
  cam.upload = { enabled: false, service: 'ftp', host: '', port: 21, url: '', path: '/', username: '', verify_tls: true, delete_local: false, ...(cam.upload || {}) };
  cam.actions = { buttons: [], ...(cam.actions || {}) };
  if (!Array.isArray(cam.actions.buttons)) cam.actions.buttons = [];
  return coerceCameraNumbers(cam);
}

function setPath(target, path, value) {
  const parts = path.split('.');
  let cursor = target;
  for (let i = 0; i < parts.length - 1; i += 1) {
    const key = parts[i];
    if (!cursor[key] || typeof cursor[key] !== 'object') cursor[key] = {};
    cursor = cursor[key];
  }
  cursor[parts[parts.length - 1]] = value;
}

let fieldSeq = 0;
function nextId() {
  fieldSeq += 1;
  return `cf-${fieldSeq}`;
}

function fText({ label, name, value = '', type = 'text', hint = '', placeholder = '', min, max, step, required = false, span2 = false, mono = false, password = false, isSet = false, disabled = false }) {
  const id = nextId();
  const ph = password ? (isSet ? '•••••••• (gesetzt – leer lassen zum Behalten)' : (placeholder || '')) : placeholder;
  const hintHtml = hint ? `<div class="field-hint">${esc(hint)}</div>` : '';
  if (password && isSet) {
    return `<div class="field ${span2 ? 'span-2' : ''}">
      <label class="field-label" for="${id}">${esc(label)}</label>
      <input class="input ${mono ? 'mono' : ''}" id="${id}" type="password" name="${esc(name)}" value="" placeholder="${esc(ph)}" data-password="1" autocomplete="new-password" ${disabled ? 'disabled' : ''}>
      ${hintHtml || '<div class="field-hint">Passwort ist gesetzt – leer lassen zum Behalten.</div>'}
    </div>`;
  }
  return `<div class="field ${span2 ? 'span-2' : ''}">
    <label class="field-label" for="${id}">${esc(label)}${required ? ' <span class="req" aria-hidden="true">*</span>' : ''}</label>
    <input class="input ${mono ? 'mono' : ''}" id="${id}" type="${type}" name="${esc(name)}" value="${password ? '' : esc(value ?? '')}" placeholder="${esc(ph || '')}"
      ${min !== undefined && min !== null ? `min="${esc(min)}"` : ''} ${max !== undefined && max !== null ? `max="${esc(max)}"` : ''}
      ${step !== undefined && step !== null ? `step="${esc(step)}"` : ''} ${required ? 'required' : ''} ${disabled ? 'disabled' : ''}
      ${password ? 'data-password="1" autocomplete="new-password"' : ''}>
    ${hintHtml}
    <div class="field-error" aria-live="polite"></div>
  </div>`;
}

function fSelect({ label, name, value, options, hint = '', span2 = false, numeric = false }) {
  const id = nextId();
  return `<div class="field ${span2 ? 'span-2' : ''}">
    <label class="field-label" for="${id}">${esc(label)}</label>
    <select class="select" id="${id}" name="${esc(name)}"${numeric ? ' data-numeric="1"' : ''}>
      ${options.map(([val, text]) => `<option value="${esc(val)}" ${String(value) === String(val) ? 'selected' : ''}>${esc(text)}</option>`).join('')}
    </select>
    ${hint ? `<div class="field-hint">${esc(hint)}</div>` : ''}
  </div>`;
}

function fSwitch({ label, name, checked, hint = '', span2 = false }) {
  const id = nextId();
  return `<div class="field ${span2 ? 'span-2' : ''}">
    <label class="switch" for="${id}">
      <input type="checkbox" id="${id}" name="${esc(name)}" ${checked ? 'checked' : ''}>
      <span class="switch-track" aria-hidden="true"></span>
      <span class="switch-label">${esc(label)}</span>
    </label>
    ${hint ? `<div class="field-hint">${esc(hint)}</div>` : ''}
  </div>`;
}

function sectionCard(title, iconName, bodyHtml, subtitle = '') {
  return `
    <section class="card">
      <div class="card-header">
        <div>
          <h2 class="card-title">${icon(iconName)}<span>${esc(title)}</span></h2>
          ${subtitle ? `<div class="card-subtitle">${esc(subtitle)}</div>` : ''}
        </div>
      </div>
      <div class="card-body">${bodyHtml}</div>
    </section>`;
}

function snapshotUrlFor(cam, width = 640, height = 360) {
  const base = cam?.urls?.snapshot_url || cam?.urls?.snapshot || `/api/v1/cameras/${encodeURIComponent(cam.id)}/snapshot.jpg`;
  const sep = base.includes('?') ? '&' : '?';
  return `${base}${sep}width=${width}&height=${height}&t=${Date.now()}`;
}

function statusBadgeHtml(cam) {
  const s = cam.state || {};
  if (!cam.enabled) return '<span class="badge badge-muted">Deaktiviert</span>';
  if (s.online === false) return '<span class="badge badge-danger"><span class="status-dot offline"></span>Offline</span>';
  if (s.motion) return '<span class="badge badge-motion"><span class="status-dot motion"></span>Bewegung</span>';
  return '<span class="badge badge-success"><span class="status-dot online"></span>Online</span>';
}

function tabGeneralHtml(cam) {
  const isLocal = cam.type === 'local';
  return `
    <div class="settings-panel">
      ${sectionCard('Grunddaten', 'camera', `
        <div class="form-grid">
          ${fText({ label: 'Name', name: 'name', value: cam.name, required: true, placeholder: 'z. B. Wohnzimmer' })}
          ${fSelect({ label: 'Kamera-Typ', name: 'type', value: cam.type, options: [['local', 'Lokale Kamera (V4L2 / ustreamer)'], ['netcam', 'Netzwerkkamera (RTSP / HTTP)'], ['mjpeg', 'MJPEG-Stream (URL)']] })}
          ${fSwitch({ label: 'Kamera aktiviert', name: 'enabled', checked: cam.enabled, hint: 'Deaktivierte Kameras werden nicht gestreamt oder aufgezeichnet.' })}
          ${fSwitch({ label: 'Nur für Administratoren', name: 'admin_only', checked: cam.admin_only, hint: 'Für Gäste in Live-Ansicht und Medien ausgeblendet.' })}
        </div>`)}

      <div data-type-group="local" ${isLocal ? '' : 'hidden'}>
        ${sectionCard('Lokales Gerät', 'video', `
          <div class="form-grid">
            ${fText({ label: 'Gerätepfad', name: 'device', value: cam.device || '/dev/video0', mono: true, placeholder: '/dev/video0', hint: 'V4L2-Gerät, z. B. /dev/video0.' })}
            ${fText({ label: 'Auflösung', name: 'resolution', value: cam.resolution || '1280x720', placeholder: '1280x720', hint: 'Format BREITExHÖHE, z. B. 1280x720 (96–4096 px).', required: true })}
            ${fText({ label: 'Bildrate (fps)', name: 'framerate', value: cam.framerate ?? 15, type: 'number', min: 1, max: 60, step: 1, required: true })}
            ${fSelect({ label: 'Rotation', name: 'rotation', value: cam.rotation, options: [['0', '0° (normal)'], ['90', '90°'], ['180', '180°'], ['270', '270°']], numeric: true })}
          </div>`)}
      </div>

      <div data-type-group="remote" ${isLocal ? 'hidden' : ''}>
        ${sectionCard('Netzwerkquelle', 'link', `
          <div class="form-grid">
            ${fText({ label: 'Quell-URL', name: 'source_url', value: cam.source_url || '', mono: true, span2: true, placeholder: 'rtsp://192.0.2.50:554/stream1' })}
            ${fText({ label: 'Benutzername (Quelle)', name: 'source_username', value: cam.source_username || '' })}
            ${fText({ label: 'Passwort (Quelle)', name: 'source_password', type: 'password', password: true, isSet: Boolean(cam.source_password_set) })}
            ${fText({ label: 'Zusätzliche Quell-Optionen', name: 'source_extra', value: cam.source_extra || '', mono: true, span2: true, placeholder: 'z. B. -rtsp_transport tcp' })}
          </div>`)}
      </div>
    </div>`;
}

function tabStreamingHtml(cam) {
  const s = cam.streaming;
  return `
    <div class="settings-panel">
      ${sectionCard('Live-Streaming', 'video', `
        <div class="form-grid">
          ${fSwitch({ label: 'Streaming aktiviert', name: 'streaming.enabled', checked: s.enabled, span2: true, hint: 'Steuert die Live-Ansicht (MJPEG-Proxy).' })}
          ${fText({ label: 'Bildrate (fps)', name: 'streaming.framerate', value: s.framerate, type: 'number', min: 1, max: 60, step: 1, hint: 'Bilder pro Sekunde für den Live-Stream (1–60).' })}
          ${fText({ label: 'Qualität', name: 'streaming.quality', value: s.quality, type: 'number', min: 1, max: 100, step: 1, hint: 'JPEG-Qualität (1–100, höher = besser).' })}
          ${fText({ label: 'Größe (%)', name: 'streaming.resize_percent', value: s.resize_percent, type: 'number', min: 10, max: 100, step: 5, hint: 'Skalierung der Stream-Auflösung in Prozent.' })}
          ${fSwitch({ label: 'Für Bewegungserkennung optimiert', name: 'streaming.motion_optimized', checked: s.motion_optimized, hint: 'Reduziert Bandbreite/CPU zulasten der Bildqualität.' })}
        </div>`)}
    </div>`;
}

function tabOverlayHtml(cam) {
  const o = cam.overlay;
  return `
    <div class="settings-panel">
      ${sectionCard('Text-Overlay im Kamerabild', 'layers', `
        <div class="form-grid">
          ${fText({ label: 'Text links', name: 'overlay.left', value: o.left || '', placeholder: 'z. B. %H:%M:%S', hint: 'Strftime-Vorlage für die linke obere Ecke (z. B. %H:%M:%S).' })}
          ${fText({ label: 'Text rechts', name: 'overlay.right', value: o.right || '', placeholder: '%Y-%m-%d %H:%M:%S', hint: 'Strftime-Vorlage für die rechte obere Ecke.' })}
          ${fText({ label: 'Skalierung', name: 'overlay.scale', value: o.scale ?? 1, type: 'number', min: 1, max: 10, step: 1, hint: 'Schriftgröße (1–10, ganzzahlig).' })}
        </div>`, 'Overlay-Texte werden bei unterstützten Kameras in das Bild eingebrannt.')}
    </div>`;
}

function ptzStatusHtml(cam) {
  const state = cam.state?.ptz;
  const detectedAt = state?.detected_at ? `<span class="text-xs muted">${esc(fmtRelative(state.detected_at))}</span>` : '';
  if (state?.available === true) {
    const protocol = String(state.protocol || '').toLowerCase() === 'v4l2' ? 'V4L2' : 'ONVIF';
    return `<div class="flex wrap" style="gap:8px;align-items:center">
      <span class="badge badge-success">${icon('checkCircle')}<span>PTZ erkannt: ${protocol}</span></span>
      ${detectedAt}
    </div>`;
  }
  if (state?.detected === true) {
    return `<div class="flex wrap" style="gap:8px;align-items:center">
      <span class="badge badge-muted">${icon('alertCircle')}<span>Kein PTZ erkannt</span></span>
      ${detectedAt}
    </div>
    ${state.reason ? `<div class="text-xs muted" style="margin-top:8px">${esc(state.reason)}</div>` : ''}`;
  }
  return `<div class="flex wrap" style="gap:8px;align-items:center">
    <span class="badge badge-muted">${icon('clock')}<span>Wird geprüft …</span></span>
  </div>`;
}

function tabPtzHtml(cam) {
  const p = cam.ptz;
  return `
    <div class="settings-panel">
      ${sectionCard('PTZ-Status', 'joystick', `
        ${ptzStatusHtml(cam)}
        <div class="alert alert-info" style="margin-top:16px">
          ${icon('info')}
          <div>Die Erkennung erfolgt automatisch beim Speichern/Start der Kamera; im Live-Ansicht-Joystick wird PTZ automatisch genutzt, sonst virtuelle Bildsteuerung (Joystick verschiebt X/Y, +/− zoomt). Die PTZ-Steuerung erfordert Administratorrechte.</div>
        </div>`)}
      ${sectionCard('PTZ-Konfiguration', 'settings', `
        <div class="form-grid">
          ${fSwitch({ label: 'PTZ automatisch erkennen und steuern', name: 'ptz.enabled', checked: p.enabled !== false, span2: true, hint: 'Aktiviert die automatische Erkennung (ONVIF für Netzwerkkameras, V4L2-Steuerelemente bei lokalen Kameras). Deaktiviert = nur virtuelle Bildsteuerung (Joystick verschiebt X/Y, +/− zoomt).' })}
          ${fText({ label: 'ONVIF-Geräteadresse (optional)', name: 'ptz.device_url', value: p.device_url || '', mono: true, span2: true, placeholder: 'http://192.0.2.50/onvif/device_service', hint: 'Leer lassen = automatisch aus Host der Quell-URL (http://<host>/onvif/device_service). Nur nötig bei abweichendem Port/Pfad.' })}
          ${fText({ label: 'ONVIF-Profil-Token (optional)', name: 'ptz.profile_token', value: p.profile_token || '', placeholder: 'z. B. profile_1', hint: 'Leer = automatisch das erste Profil mit PTZ-Konfiguration verwenden.' })}
          ${fText({ label: 'ONVIF-Benutzername (optional)', name: 'ptz.username', value: p.username || '', hint: 'Leer = Zugangsdaten der Quelle verwenden.' })}
          ${fText({ label: 'ONVIF-Passwort (optional)', name: 'ptz.password', type: 'password', password: true, isSet: Boolean(p.password_set), hint: 'Leer = gespeichertes Passwort bzw. Zugangsdaten der Quelle verwenden.' })}
        </div>`)}
    </div>`;
}

function speakerProtocolLabel(protocol) {
  if (protocol === 'onvif') return 'ONVIF';
  if (protocol === 'system') return 'System';
  return '';
}

function voiceStatusHtml(cam) {
  const state = cam.state?.voice && typeof cam.state.voice === 'object' ? cam.state.voice : null;
  const sys = state?.system_speaker && typeof state.system_speaker === 'object' ? state.system_speaker : null;
  const camSpk = state?.camera_speaker && typeof state.camera_speaker === 'object' ? state.camera_speaker : null;
  const sysAt = sys?.detected_at ? `<span class="text-xs muted">${esc(fmtRelative(sys.detected_at))}</span>` : '';
  const camAt = camSpk?.detected_at ? `<span class="text-xs muted">${esc(fmtRelative(camSpk.detected_at))}</span>` : '';
  let sysBadge;
  if (!sys) {
    sysBadge = `<span class="badge badge-muted">${icon('clock')}<span>Systemlautsprecher wird geprüft …</span></span>`;
  } else if (sys.available === true) {
    const proto = speakerProtocolLabel(sys.protocol);
    sysBadge = `<span class="badge badge-success">${icon('checkCircle')}<span>Systemlautsprecher verfügbar${proto ? ` (${esc(proto)})` : ''}</span></span>`;
  } else {
    sysBadge = `<span class="badge badge-danger">${icon('alertCircle')}<span>Kein Systemlautsprecher verfügbar</span></span>`;
  }
  let camBadge;
  if (!camSpk) {
    camBadge = `<span class="badge badge-muted">${icon('clock')}<span>Kamera-Lautsprecher wird erkannt …</span></span>`;
  } else if (camSpk.available === true && camSpk.detected === true) {
    const proto = speakerProtocolLabel(camSpk.protocol);
    camBadge = `<span class="badge badge-success">${icon('checkCircle')}<span>Kamera-Lautsprecher erkannt${proto ? ` (${esc(proto)})` : ''}</span></span>`;
  } else if (camSpk.available === true) {
    camBadge = `<span class="badge badge-muted">${icon('alertCircle')}<span>Kamera-Lautsprecher nicht erkannt</span></span>`;
  } else if (camSpk.detected === true) {
    camBadge = `<span class="badge badge-motion">${icon('alertCircle')}<span>Kamera-Lautsprecher nicht verfügbar</span></span>`;
  } else {
    camBadge = `<span class="badge badge-muted">${icon('alertCircle')}<span>Kein Kamera-Lautsprecher erkannt</span></span>`;
  }
  const sysReason = sys && sys.available !== true && sys.reason
    ? `<div class="text-xs muted" style="margin-top:6px">${esc(sys.reason)}</div>`
    : '';
  const camReason = camSpk?.reason
    ? `<div class="text-xs muted" style="margin-top:6px">${esc(camSpk.reason)}</div>`
    : '';
  const activeLabel = state?.active
    ? `Sprachausgabe derzeit aktiv${state.active_output ? ` (${state.active_output === 'camera' ? 'Kamera-Lautsprecher' : 'Systemlautsprecher'})` : ''}.`
    : '';
  const playbackDeferred = !camSpk || camSpk.available !== true;
  return `
    <div class="stack-3">
      <div>
        <div class="flex wrap" style="gap:8px;align-items:center">
          <span class="text-sm" style="font-weight:600">Systemlautsprecher</span>
          ${sysBadge}
          ${sysAt}
        </div>
        ${sysReason}
      </div>
      <div>
        <div class="flex wrap" style="gap:8px;align-items:center">
          <span class="text-sm" style="font-weight:600">Kamera-Lautsprecher</span>
          ${camBadge}
          ${camAt}
        </div>
        ${camReason}
      </div>
      ${activeLabel ? `<div class="text-xs muted">${esc(activeLabel)}</div>` : ''}
      ${playbackDeferred ? `<div class="alert alert-info">${icon('info')}<div>Die Wiedergabe über den Kamera-Lautsprecher ist in v1 noch nicht verfügbar – die Erkennung wird bereits angezeigt. Die Option „Lautsprecher der Kamera“ wird automatisch freigeschaltet, sobald die Wiedergabe unterstützt wird.</div></div>` : ''}
    </div>`;
}

function tabVoiceHtml(cam) {
  const state = cam.state?.voice && typeof cam.state.voice === 'object' ? cam.state.voice : null;
  const camSpk = state?.camera_speaker && typeof state.camera_speaker === 'object' ? state.camera_speaker : {};
  const camAvailable = camSpk.available === true;
  const storedOutput = cam.voice?.output === 'camera' ? 'camera' : 'system';
  const camLabel = camAvailable
    ? 'Lautsprecher der Kamera'
    : (camSpk.detected === true ? 'Lautsprecher der Kamera (nicht verfügbar)' : 'Lautsprecher der Kamera (nicht erkannt)');
  const selectId = nextId();
  return `
    <div class="settings-panel">
      ${sectionCard('Sprachausgabe-Status', 'speaker', `
        <div data-voice-status>${voiceStatusHtml(cam)}</div>
        <div class="flex wrap" style="margin-top:16px;align-items:center;gap:10px">
          <button type="button" class="btn btn-sm" data-action="voice-detect">${icon('refresh')}<span>Erneut erkennen</span></button>
          <span class="text-xs muted">Startet die Lautsprecher-Erkennung erneut.</span>
        </div>`)}
      ${sectionCard('Standard-Ausgabe', 'mic', `
        <div class="form-grid">
          <div class="field span-2">
            <label class="field-label" for="${selectId}">Ausgabegerät</label>
            <select class="select" id="${selectId}" name="voice.output">
              <option value="system" ${storedOutput === 'system' ? 'selected' : ''}>Systemlautsprecher (Server)</option>
              <option value="camera"${camAvailable ? '' : ' disabled'} ${storedOutput === 'camera' ? 'selected' : ''} title="${esc(camSpk.reason || camLabel)}">${esc(camLabel)}</option>
            </select>
            <div class="field-hint">Standard-Ausgabe für diese Kamera. In der Live-Ansicht kann die Ausgabe für die aktuelle Sitzung geändert werden. Audio wird nur während des Drückens übertragen und nicht gespeichert.</div>
            ${!camAvailable ? '<div class="field-hint">Die Wiedergabe über den Kamera-Lautsprecher ist in v1 noch nicht verfügbar; die Option wird automatisch freigeschaltet, sobald die Wiedergabe unterstützt wird.</div>' : ''}
          </div>
        </div>`)}
    </div>`;
}

function tabMotionHtml(cam) {
  const m = cam.motion;
  return `
    <div class="settings-panel">
      ${sectionCard('Bewegungserkennung', 'activity', `
        <div class="form-grid">
          ${fSwitch({ label: 'Bewegungserkennung aktiviert', name: 'motion.enabled', checked: m.enabled, span2: true })}
          ${fText({ label: 'Schwellwert (%)', name: 'motion.threshold_percent', value: m.threshold_percent, type: 'number', min: 0, max: 100, step: 0.1, required: true, hint: 'Anteil geänderter Pixel, ab dem Bewegung ausgelöst wird.' })}
          ${fText({ label: 'Pixel-Differenz-Schwellwert', name: 'motion.pixel_diff_threshold', value: m.pixel_diff_threshold, type: 'number', min: 0, max: 255, step: 1 })}
          ${fText({ label: 'Rauschpegel', name: 'motion.noise_level', value: m.noise_level, type: 'number', min: 0, max: 255, step: 1 })}
          ${fText({ label: 'Lichtschalter-Empfindlichkeit (%)', name: 'motion.light_switch_percent', value: m.light_switch_percent, type: 'number', min: 0, max: 100, step: 1 })}
          ${fText({ label: 'Maximaler Schwellwert', name: 'motion.threshold_maximum', value: m.threshold_maximum, type: 'number', min: 0, step: 1 })}
          ${fText({ label: 'Min. Bewegungs-Frames', name: 'motion.minimum_motion_frames', value: m.minimum_motion_frames, type: 'number', min: 1, max: 100, step: 1 })}
          ${fText({ label: 'Ereignis-Lücke (Sek.)', name: 'motion.event_gap_seconds', value: m.event_gap_seconds, type: 'number', min: 0, max: 3600, step: 1, hint: 'Pause zwischen Ereignissen, bevor ein neues gestartet wird.' })}
          ${fText({ label: 'Min. Intervall (Sek.)', name: 'motion.min_interval_seconds', value: m.min_interval_seconds, type: 'number', min: 0, max: 86400, step: 1 })}
          ${fText({ label: 'Max. Ereignisse pro Minute', name: 'motion.max_per_minute', value: m.max_per_minute, type: 'number', min: 1, max: 1000, step: 1 })}
          ${fSwitch({ label: 'Despeckle (Rauschfilter)', name: 'motion.despeckle', checked: m.despeckle })}
          ${fSwitch({ label: 'Schwellwert-Tuning', name: 'motion.threshold_tune', checked: m.threshold_tune })}
          ${fSwitch({ label: 'Rausch-Tuning', name: 'motion.noise_tune', checked: m.noise_tune })}
          ${fSwitch({ label: 'Änderungen anzeigen', name: 'motion.show_changes', checked: m.show_changes })}
          ${fSwitch({ label: 'Bewegung lokalisieren', name: 'motion.locate_motion', checked: m.locate_motion })}
          ${fSwitch({ label: 'Debug-Medien speichern', name: 'motion.create_debug_media', checked: m.create_debug_media })}
        </div>`)}

      ${sectionCard('Privatsphäre-Maske', 'shield', `
        <div class="form-grid" style="margin-bottom:16px">
          ${fSwitch({ label: 'Maske aktiviert', name: 'motion.mask_enabled', checked: m.mask_enabled, hint: 'Maskierte Bereiche werden bei der Bewegungserkennung ignoriert.' })}
        </div>
        <div data-mask-slot></div>`, '32 × 18 Raster – Bereiche markieren, die nicht auf Bewegung überwacht werden.')}
    </div>`;
}

function tabPicturesHtml(cam) {
  const p = cam.pictures;
  return `
    <div class="settings-panel">
      ${sectionCard('Standbilder', 'image', `
        <div class="form-grid">
          ${fSwitch({ label: 'Standbild-Aufnahme aktiviert', name: 'pictures.enabled', checked: p.enabled, span2: true })}
          ${fSelect({ label: 'Aufnahmemodus', name: 'pictures.mode', value: p.mode || 'motion-triggered', options: [
            ['motion-triggered', 'Bei Bewegung (fortlaufend)'],
            ['motion-triggered-one', 'Bei Bewegung (ein Bild pro Ereignis)'],
            ['interval', 'Intervall'],
            ['all-frames', 'Alle Frames'],
            ['manual', 'Nur manuell'],
          ] })}
          ${fText({ label: 'Intervall (Sekunden)', name: 'pictures.interval_seconds', value: p.interval_seconds, type: 'number', min: 1, max: 86400, step: 1 })}
          ${fText({ label: 'Qualität', name: 'pictures.quality', value: p.quality, type: 'number', min: 1, max: 100, step: 1 })}
          ${fText({ label: 'Dateinamen-Vorlage', name: 'pictures.filename_template', value: p.filename_template || '', mono: true, placeholder: '%Y-%m-%d/%H-%M-%S' })}
          ${fText({ label: 'Aufbewahrung (Tage)', name: 'pictures.preserve_days', value: p.preserve_days, type: 'number', min: 0, max: 3650, step: 1, hint: '0 = unbegrenzt aufbewahren.' })}
          ${fText({ label: 'Pre-Capture-Frames', name: 'pictures.pre_capture_frames', value: p.pre_capture_frames, type: 'number', min: 0, max: 300, step: 1 })}
          ${fText({ label: 'Post-Capture-Frames', name: 'pictures.post_capture_frames', value: p.post_capture_frames, type: 'number', min: 0, max: 300, step: 1 })}
          ${fSwitch({ label: 'Manueller Schnappschuss erlaubt', name: 'pictures.manual_snapshot', checked: p.manual_snapshot !== false })}
        </div>`)}
      ${sectionCard('Schnappschuss jetzt', 'camera', `
        <div class="flex wrap">
          <button type="button" class="btn" data-action="snapshot-now">${icon('camera')}<span>Schnappschuss aufnehmen</span></button>
          <span class="text-xs muted">Löst die Aktion <span class="mono">snapshot</span> sofort aus.</span>
        </div>`)}
    </div>`;
}

function tabMoviesHtml(cam) {
  const m = cam.movies;
  return `
    <div class="settings-panel">
      ${sectionCard('Videoaufnahmen', 'film', `
        <div class="form-grid">
          ${fSwitch({ label: 'Videoaufnahme aktiviert', name: 'movies.enabled', checked: m.enabled, span2: true })}
          ${fSelect({ label: 'Aufnahmemodus', name: 'movies.mode', value: m.mode || 'motion-triggered', options: [['motion-triggered', 'Bei Bewegung'], ['continuous', 'Durchgehend']] })}
          ${fSelect({ label: 'Codec', name: 'movies.codec', value: m.codec || 'libx264', options: [
            ['libx264', 'libx264 (H.264 Software)'],
            ['libx265', 'libx265 (H.265 Software)'],
            ['h264_vaapi', 'h264_vaapi (Hardware)'],
            ['h264_v4l2m2m', 'h264_v4l2m2m (V4L2 Hardware)'],
            ['copy', 'copy (kein Neukodieren)'],
          ] })}
          ${fText({ label: 'Qualität', name: 'movies.quality', value: m.quality, type: 'number', min: 1, max: 100, step: 1 })}
          ${fText({ label: 'Maximale Länge (Sekunden)', name: 'movies.max_length_seconds', value: m.max_length_seconds, type: 'number', min: 1, max: 3600, step: 1 })}
          ${fText({ label: 'Dateinamen-Vorlage', name: 'movies.filename_template', value: m.filename_template || '', mono: true, placeholder: '%Y-%m-%d/%H-%M-%S' })}
          ${fText({ label: 'Aufbewahrung (Tage)', name: 'movies.preserve_days', value: m.preserve_days, type: 'number', min: 0, max: 3650, step: 1, hint: '0 = unbegrenzt aufbewahren.' })}
          ${fSwitch({ label: 'Passthrough', name: 'movies.passthrough', checked: m.passthrough, hint: 'Stream ohne Neukodierung durchreichen (falls unterstützt).' })}
        </div>`)}
    </div>`;
}

function tabTimelapseHtml(cam) {
  const t = cam.timelapse;
  return `
    <div class="settings-panel">
      ${sectionCard('Timelapse', 'timer', `
        <div class="form-grid">
          ${fSwitch({ label: 'Timelapse aktiviert', name: 'timelapse.enabled', checked: t.enabled, span2: true, hint: 'Erzeugt regelmäßig Standbilder für spätere Timelapse-Videos.' })}
          ${fText({ label: 'Intervall (Sekunden)', name: 'timelapse.interval_seconds', value: t.interval_seconds, type: 'number', min: 1, max: 86400, step: 1 })}
          ${fText({ label: 'FPS', name: 'timelapse.fps', value: t.fps, type: 'number', min: 1, max: 60, step: 1 })}
          ${fText({ label: 'Aufbewahrung (Tage)', name: 'timelapse.preserve_days', value: t.preserve_days, type: 'number', min: 0, max: 3650, step: 1, hint: '0 = unbegrenzt aufbewahren.' })}
        </div>`, 'Timelapse-Videos können im Bereich Medien aus den Standbildern erstellt werden.')}
    </div>`;
}

function tabScheduleHtml(cam) {
  const s = cam.schedule;
  return `
    <div class="settings-panel">
      ${sectionCard('Zeitplan', 'calendar', `
        <div class="form-grid" style="margin-bottom:16px">
          ${fSwitch({ label: 'Zeitplan aktiviert', name: 'schedule.enabled', checked: s.enabled, hint: 'Steuert, wann die Bewegungserkennung aktiv ist.' })}
          ${fSelect({ label: 'Modus', name: 'schedule.mode', value: s.mode || 'during', options: [['during', 'Während der Zeiträume aktiv'], ['outside', 'Außerhalb der Zeiträume aktiv']] })}
        </div>
        <div data-schedule-slot></div>`, 'Wöchentliche Zeitfenster für die Bewegungserkennung.')}
    </div>`;
}

function tabNotificationsHtml() {
  return `
    <div class="settings-panel">
      ${sectionCard('Benachrichtigungen', 'bell', '<div data-notifications-slot></div>', 'Dienste werden bei Bewegungsereignissen, Bildern und Videos benachrichtigt. Passwörter und Tokens werden nur angezeigt, wenn sie gesetzt sind.')}
    </div>`;
}

function tabUploadHtml(cam) {
  const u = cam.upload;
  return `
    <div class="settings-panel">
      ${sectionCard('Speicher & Upload', 'cloudUpload', `
        <div class="form-grid">
          ${fSwitch({ label: 'Upload aktiviert', name: 'upload.enabled', checked: u.enabled, span2: true })}
          ${fSelect({ label: 'Dienst', name: 'upload.service', value: u.service || 'ftp', options: [['ftp', 'FTP (unverschlüsselt)'], ['ftps', 'FTPS (TLS)'], ['webdav', 'WebDAV (HTTP/HTTPS)']] })}
          ${fText({ label: 'Host', name: 'upload.host', value: u.host || '', placeholder: 'nas.example.local' })}
          ${fText({ label: 'Port', name: 'upload.port', value: u.port ?? 21, type: 'number', min: 1, max: 65535, step: 1 })}
          ${fText({ label: 'URL', name: 'upload.url', value: u.url || '', mono: true, placeholder: 'https://nas.example.local/webdav' })}
          ${fText({ label: 'Zielpfad', name: 'upload.path', value: u.path || '/', mono: true, placeholder: '/aufnahmen/kamera1', hint: 'Absoluter Pfad beginnend mit /.' })}
          ${fText({ label: 'Benutzername', name: 'upload.username', value: u.username || '' })}
          ${fText({ label: 'Passwort', name: 'upload.password', type: 'password', password: true, isSet: Boolean(u.password_set) })}
          ${fSwitch({ label: 'TLS-Zertifikat prüfen', name: 'upload.verify_tls', checked: u.verify_tls !== false })}
          ${fSwitch({ label: 'Lokale Datei nach Upload löschen', name: 'upload.delete_local', checked: u.delete_local })}
        </div>
        <div class="alert alert-warning" data-ftp-warning style="margin-top:16px" ${u.service === 'ftp' ? '' : 'hidden'}>
          ${icon('alertTriangle')}
          <div><strong>Unverschlüsseltes FTP:</strong> Zugangsdaten und Aufnahmen werden im Klartext übertragen. Verwende nach Möglichkeit <strong>FTPS</strong> oder <strong>WebDAV mit HTTPS</strong>.</div>
        </div>`)}
    </div>`;
}

function actionRowHtml(action = {}) {
  return `
    <div class="action-row" data-action-row>
      <input class="input input-sm mono" type="text" data-action-field="id" value="${esc(action.id || '')}" placeholder="ID (z. B. licht_an)" aria-label="Aktions-ID">
      <input class="input input-sm action-name-field" type="text" data-action-field="name" value="${esc(action.name || '')}" placeholder="Anzeigename" aria-label="Aktionsname">
      <input class="input input-sm mono" type="text" data-action-field="command" value="${esc(action.command || '')}" placeholder="Befehl (z. B. /usr/local/bin/licht-an.sh)" aria-label="Befehl">
      <button type="button" class="btn btn-icon btn-danger" data-remove-action aria-label="Aktion entfernen" title="Aktion entfernen">${icon('trash')}</button>
    </div>`;
}

function tabActionsHtml(cam) {
  const buttons = cam.actions?.buttons || [];
  return `
    <div class="settings-panel">
      ${sectionCard('Eigene Aktionsbuttons', 'zap', `
        <div class="stack-3">
          <div class="action-list" data-action-list>
            ${buttons.length ? buttons.map(actionRowHtml).join('') : ''}
          </div>
          <div class="text-xs muted" data-actions-empty ${buttons.length ? 'hidden' : ''}>Noch keine eigenen Aktionen definiert.</div>
          <div>
            <button type="button" class="btn btn-sm" data-add-action>${icon('plus')}<span>Aktion hinzufügen</span></button>
          </div>
          <div class="alert alert-warning">${icon('alertTriangle')}<div><strong>Sicherheitshinweis:</strong> Befehle werden mit den Rechten des Eule-Dienstes ausgeführt. IDs dürfen nur Buchstaben, Ziffern, <span class="mono">_</span> und <span class="mono">-</span> enthalten.</div></div>
          <div class="field-hint">Die ID wird Teil der Aktions-URL (<span class="mono">/api/v1/cameras/&lt;id&gt;/actions/&lt;aktion&gt;</span>) und erscheint als Schnellaktion in der Live-Ansicht.</div>
        </div>`, 'Zusätzliche Buttons für die Live-Ansicht, die eigene Befehle auf dem Server ausführen.')}

      ${sectionCard('Erweitert & Laufzeit', 'sliders', `
        <div class="form-grid">
          ${fText({ label: 'Zusätzliche Motion-Optionen', name: 'extra_motion_options', value: cam.extra_motion_options || '', mono: true, span2: true, placeholder: 'z. B. zusätzliche Parameter für die Bewegungserkennung', hint: 'Freitext für seltene/experimentelle Optionen der Bewegungserkennung.' })}
        </div>
        <hr class="form-divider">
        <dl class="info-list">
          <div class="info-row"><dt>Kamera-ID</dt><dd class="mono">${esc(cam.id ?? '–')}</dd></div>
          <div class="info-row"><dt>Status</dt><dd>${statusBadgeHtml(cam)}</dd></div>
          <div class="info-row"><dt>Letzte Bewegung</dt><dd>${cam.state?.last_motion_at ? esc(fmtRelative(cam.state.last_motion_at)) : '–'}</dd></div>
          <div class="info-row"><dt>Letzter Fehler</dt><dd style="color:var(--danger)">${esc(cam.state?.last_error || '–')}</dd></div>
          <div class="info-row"><dt>Snapshot-URL</dt><dd class="mono text-xs">${esc(cam.urls?.snapshot_url || cam.urls?.snapshot || `/api/v1/cameras/${cam.id}/snapshot.jpg`)}</dd></div>
          <div class="info-row"><dt>Stream-URL</dt><dd class="mono text-xs">${esc(cam.urls?.stream_url || cam.urls?.stream || `/api/v1/cameras/${cam.id}/stream.mjpg`)}</dd></div>
        </dl>`)}
    </div>`;
}

function tabContentHtml(tabId, cam) {
  switch (tabId) {
    case 'streaming': return tabStreamingHtml(cam);
    case 'overlay': return tabOverlayHtml(cam);
    case 'ptz': return tabPtzHtml(cam);
    case 'voice': return tabVoiceHtml(cam);
    case 'motion': return tabMotionHtml(cam);
    case 'pictures': return tabPicturesHtml(cam);
    case 'movies': return tabMoviesHtml(cam);
    case 'timelapse': return tabTimelapseHtml(cam);
    case 'schedule': return tabScheduleHtml(cam);
    case 'notifications': return tabNotificationsHtml();
    case 'upload': return tabUploadHtml(cam);
    case 'actions': return tabActionsHtml(cam);
    case 'general':
    default: return tabGeneralHtml(cam);
  }
}

export async function render(ctx) {
  const id = ctx.params.id;
  const isAdmin = ctx.isAdmin;
  const signal = ctx.signal;

  if (!isAdmin) {
    return {
      node: el(`
        <div>
          <div class="page-header">
            <div class="page-heading">
              <a class="back-link" href="/cameras" style="padding-left:0">${icon('chevronLeft')}<span>Kameras</span></a>
              <h1 class="page-title">Kamera-Einstellungen</h1>
            </div>
          </div>
          <div class="empty-state">
            <div class="empty-icon">${icon('lock')}</div>
            <div class="empty-title">Nur für Administratoren</div>
            <div class="empty-text">Kamera-Einstellungen können nur von Administratoren geändert werden.</div>
            <a class="btn btn-primary" href="/cameras">Zur Kameraübersicht</a>
          </div>
        </div>`),
      title: 'Kamera-Einstellungen',
      context: { section: 'Kameras', detail: 'Einstellungen' },
    };
  }

  const raw = await api(`/cameras/${encodeURIComponent(id)}`, { signal });
  let cam = normalizeCamera(Array.isArray(raw) ? raw[0] : (raw?.camera || raw));
  if (signal?.aborted) return { node: el('<div></div>') };

  const hasVoiceConfig = Boolean(cam.voice && typeof cam.voice === 'object');
  const visibleTabs = TABS.filter((tab) => tab.id !== 'voice' || hasVoiceConfig);
  const tabParam = ctx.params.tab || 'general';
  const tabId = visibleTabs.some((t) => t.id === tabParam) ? tabParam : 'general';

  const node = el(`
    <div>
      <div class="settings-top">
        <div class="settings-top-left">
          <a class="back-link" href="/cameras">${icon('chevronLeft')}<span>Kameras</span></a>
          <div class="page-heading">
            <h1 class="page-title" data-cam-title>${esc(cam.name || `Kamera ${cam.id}`)}</h1>
            <div class="flex wrap" style="gap:8px">
              <span data-cam-status>${statusBadgeHtml(cam)}</span>
              <span class="text-xs muted">Kamera-Einstellungen · ID ${esc(cam.id)}</span>
            </div>
          </div>
        </div>
        <div class="page-actions">
          <button type="button" class="btn" data-action="test-camera">${icon('beaker')}<span>Verbindung testen</span></button>
          <a class="btn" href="/live/${encodeURIComponent(cam.id)}">${icon('video')}<span>Live-Ansicht</span></a>
        </div>
      </div>

      <nav class="tabs settings-tabs" role="tablist" aria-label="Kamera-Einstellungen">
        ${visibleTabs.map((tab) => `
          <a class="tab" role="tab" href="/cameras/${encodeURIComponent(cam.id)}/${tab.id}" data-tab-link="${tab.id}"
             aria-selected="${tab.id === tabId}" tabindex="${tab.id === tabId ? '0' : '-1'}">
            ${icon(tab.icon)}<span>${esc(tab.label)}</span>
          </a>`).join('')}
      </nav>

      <form data-camera-form novalidate>
        <div class="settings-content">
          <div class="settings-panel" role="tabpanel" aria-label="${esc(TABS.find((t) => t.id === tabId)?.label || 'Einstellungen')}" data-tab-panel></div>
        </div>
        <div class="settings-footer" data-settings-footer>
          <span class="dirty-indicator" data-dirty-indicator aria-live="polite">${icon('checkCircle')}<span data-dirty-text>Keine Änderungen</span></span>
          <div class="settings-footer-actions">
            <button type="button" class="btn btn-ghost" data-action="discard" disabled>${icon('rotateCcw')}<span>Verwerfen</span></button>
            <button type="button" class="btn btn-primary" data-action="save" disabled>${icon('save')}<span>Speichern</span></button>
          </div>
        </div>
      </form>
    </div>`);

  const formEl = node.querySelector('[data-camera-form]');
  const panelEl = node.querySelector('[data-tab-panel]');
  const footerEl = node.querySelector('[data-settings-footer]');
  const dirtyIndicator = node.querySelector('[data-dirty-indicator]');
  const dirtyText = node.querySelector('[data-dirty-text]');
  const discardBtn = node.querySelector('[data-action="discard"]');
  const saveBtn = node.querySelector('[data-action="save"]');
  const testBtn = node.querySelector('[data-action="test-camera"]');
  const titleEl = node.querySelector('[data-cam-title]');
  const statusEl = node.querySelector('[data-cam-status]');

  let maskEditor = null;
  let scheduleEditor = null;
  let notificationsForm = null;
  let baseline = '';
  let dirty = false;
  let saving = false;
  let destroyed = false;
  let detectBusy = false;

  function collectActions() {
    const rows = panelEl.querySelectorAll('[data-action-row]');
    const buttons = [];
    for (const row of rows) {
      const idVal = row.querySelector('[data-action-field="id"]').value.trim();
      const nameVal = row.querySelector('[data-action-field="name"]').value.trim();
      const cmdVal = row.querySelector('[data-action-field="command"]').value.trim();
      if (!idVal && !nameVal && !cmdVal) continue;
      buttons.push({ id: idVal, name: nameVal, command: cmdVal });
    }
    return buttons;
  }

  function scrapeForm() {
    const payload = deepClone(cam);
    stripFlags(payload);
    // CameraConfig expects plaintext secret fields (empty string preserves stored secrets).
    if (typeof payload.source_password !== 'string') payload.source_password = '';
    for (const input of panelEl.querySelectorAll('[name]')) {
      const name = input.name;
      if (!name) continue;
      if (input.type === 'checkbox') {
        setPath(payload, name, Boolean(input.checked));
      } else if (input.dataset.password === '1') {
        if (input.value !== '') setPath(payload, name, input.value);
      } else if (input.type === 'number' || input.dataset.numeric === '1') {
        if (input.value === '') continue;
        const num = Number(input.value);
        if (Number.isFinite(num)) setPath(payload, name, num);
      } else {
        setPath(payload, name, input.value);
      }
    }
    if (maskEditor) {
      payload.motion = payload.motion || {};
      payload.motion.mask_cells = maskEditor.getCells();
      payload.motion.mask_cols = 32;
      payload.motion.mask_rows = 18;
    }
    if (scheduleEditor) {
      payload.schedule = payload.schedule || {};
      payload.schedule.days = scheduleEditor.getDays();
      for (const key of DAY_KEYS) if (!Array.isArray(payload.schedule.days[key])) payload.schedule.days[key] = [];
    }
    if (notificationsForm) {
      payload.notifications = notificationsForm.getValue();
    }
    payload.upload = payload.upload || {};
    if (typeof payload.upload.password !== 'string') payload.upload.password = '';
    payload.ptz = payload.ptz || {};
    if (typeof payload.ptz.password !== 'string') payload.ptz.password = '';
    if (tabId === 'actions' || panelEl.querySelector('[data-action-row]')) {
      payload.actions = { ...(payload.actions || {}), buttons: collectActions() };
    }
    stripFlags(payload);
    delete payload.state;
    delete payload.urls;
    return coerceCameraNumbers(payload);
  }

  function updateDirty() {
    const current = JSON.stringify(scrapeForm());
    const nextDirty = current !== baseline;
    dirty = nextDirty;
    footerEl.classList.toggle('is-stuck', dirty);
    dirtyIndicator.classList.toggle('is-dirty', dirty);
    dirtyIndicator.innerHTML = `${icon(dirty ? 'alertCircle' : 'checkCircle')}<span data-dirty-text>${dirty ? 'Ungespeicherte Änderungen' : 'Keine Änderungen'}</span>`;
    saveBtn.disabled = !dirty || saving;
    discardBtn.disabled = !dirty || saving;
  }

  function teardownTab() {
    maskEditor?.destroy();
    maskEditor = null;
    scheduleEditor = null;
    notificationsForm = null;
  }

  function mountTab({ resetBaseline = false } = {}) {
    teardownTab();
    panelEl.innerHTML = tabContentHtml(tabId, cam);
    if (tabId === 'motion') {
      const slot = panelEl.querySelector('[data-mask-slot]');
      if (slot) {
        maskEditor = createMaskEditor({
          maskCols: 32,
          maskRows: 18,
          initialCells: cam.motion.mask_cells || [],
          snapshotUrl: snapshotUrlFor(cam),
          snapshotAttempts: cam.enabled ? 4 : 1,
          onChange: updateDirty,
        });
        slot.appendChild(maskEditor.node);
      }
    } else if (tabId === 'schedule') {
      const slot = panelEl.querySelector('[data-schedule-slot]');
      if (slot) {
        scheduleEditor = createScheduleEditor({
          days: cam.schedule.days || {},
          onChange: updateDirty,
        });
        slot.appendChild(scheduleEditor.node);
      }
    } else if (tabId === 'notifications') {
      const slot = panelEl.querySelector('[data-notifications-slot]');
      if (slot) {
        notificationsForm = createNotificationsForm({
          cameraId: cam.id,
          value: cam.notifications,
          onChange: updateDirty,
        });
        slot.appendChild(notificationsForm.node);
      }
    } else if (tabId === 'general') {
      const typeSelect = panelEl.querySelector('select[name="type"]');
      typeSelect?.addEventListener('change', () => {
        const isLocal = typeSelect.value === 'local';
        panelEl.querySelector('[data-type-group="local"]').hidden = !isLocal;
        panelEl.querySelector('[data-type-group="remote"]').hidden = isLocal;
      });
    } else if (tabId === 'upload') {
      const serviceSelect = panelEl.querySelector('select[name="upload.service"]');
      const warning = panelEl.querySelector('[data-ftp-warning]');
      serviceSelect?.addEventListener('change', () => {
        if (warning) warning.hidden = serviceSelect.value !== 'ftp';
      });
    }
    if (resetBaseline || !baseline) {
      baseline = JSON.stringify(scrapeForm());
    }
    updateDirty();
  }

  // Input events update dirty state
  panelEl.addEventListener('input', updateDirty);
  panelEl.addEventListener('change', updateDirty);

  // Custom action rows
  panelEl.addEventListener('click', (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    if (target.closest('[data-add-action]')) {
      const list = panelEl.querySelector('[data-action-list]');
      const empty = panelEl.querySelector('[data-actions-empty]');
      const holder = document.createElement('div');
      holder.innerHTML = actionRowHtml({});
      const row = holder.firstElementChild;
      list.appendChild(row);
      if (empty) empty.hidden = true;
      row.querySelector('[data-action-field="id"]')?.focus();
      updateDirty();
      return;
    }
    const removeBtn = target.closest('[data-remove-action]');
    if (removeBtn) {
      const row = removeBtn.closest('[data-action-row]');
      const list = panelEl.querySelector('[data-action-list]');
      row?.remove();
      const empty = panelEl.querySelector('[data-actions-empty]');
      if (empty) empty.hidden = Boolean(list?.querySelector('[data-action-row]'));
      updateDirty();
      return;
    }
    const detectBtn = target.closest('[data-action="voice-detect"]');
    if (detectBtn) {
      if (detectBusy) return;
      detectBusy = true;
      setBusy(detectBtn, true);
      (async () => {
        try {
          await api(`/cameras/${encodeURIComponent(id)}/voice/detect`, { method: 'POST' });
          const fresh = await api(`/cameras/${encodeURIComponent(id)}`);
          if (destroyed) return;
          const freshCam = Array.isArray(fresh) ? fresh[0] : (fresh?.camera || fresh);
          if (freshCam?.state?.voice && typeof freshCam.state.voice === 'object') {
            cam.state = { ...(cam.state || {}), voice: freshCam.state.voice };
          }
          const statusSlot = panelEl.querySelector('[data-voice-status]');
          if (statusSlot) statusSlot.innerHTML = voiceStatusHtml(cam);
          toastSuccess('Lautsprecher-Erkennung aktualisiert.');
        } catch (err) {
          if (!destroyed) toastError(err?.message || 'Lautsprecher-Erkennung fehlgeschlagen.');
        } finally {
          detectBusy = false;
          if (detectBtn.isConnected) setBusy(detectBtn, false);
        }
      })();
      return;
    }
    const snapshotBtn = target.closest('[data-action="snapshot-now"]');
    if (snapshotBtn) {
      setBusy(snapshotBtn, true);
      api(`/cameras/${encodeURIComponent(cam.id)}/actions/snapshot`, { method: 'POST' })
        .then((res) => toastSuccess(res?.message || 'Schnappschuss aufgenommen.'))
        .catch((err) => toastError(err?.message || 'Schnappschuss fehlgeschlagen.'))
        .finally(() => setBusy(snapshotBtn, false));
    }
  });

  // Tabs keyboard navigation (arrow keys move between tab links)
  node.querySelector('.settings-tabs').addEventListener('keydown', (event) => {
    const link = event.target instanceof Element ? event.target.closest('[data-tab-link]') : null;
    if (!link) return;
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const links = Array.from(node.querySelectorAll('[data-tab-link]'));
    const idx = links.indexOf(link);
    let nextIdx = idx;
    if (event.key === 'ArrowRight') nextIdx = (idx + 1) % links.length;
    if (event.key === 'ArrowLeft') nextIdx = (idx - 1 + links.length) % links.length;
    if (event.key === 'Home') nextIdx = 0;
    if (event.key === 'End') nextIdx = links.length - 1;
    links[nextIdx]?.focus();
    links[nextIdx]?.click();
  });

  function validateBeforeSave() {
    const nameInput = panelEl.querySelector('input[name="name"]');
    if (nameInput) {
      const field = nameInput.closest('.field');
      const errEl = field?.querySelector('.field-error');
      if (!nameInput.value.trim()) {
        field?.classList.add('has-error');
        if (errEl) errEl.textContent = 'Bitte einen Namen eingeben.';
        nameInput.focus();
        return false;
      }
      field?.classList.remove('has-error');
      if (errEl) errEl.textContent = '';
    }
    for (const input of panelEl.querySelectorAll('input, select, textarea')) {
      if (input.disabled || input.closest('[hidden]')) continue;
      if (!input.checkValidity()) {
        input.reportValidity();
        input.focus();
        return false;
      }
    }
    if (panelEl.querySelector('[data-action-row]')) {
      const actionRows = panelEl.querySelectorAll('[data-action-row]');
      if (actionRows.length > 32) {
        toastError('Es sind höchstens 32 eigene Aktionen erlaubt.');
        return false;
      }
      const seenIds = new Set();
      for (const row of actionRows) {
        const idInput = row.querySelector('[data-action-field="id"]');
        const nameInput = row.querySelector('[data-action-field="name"]');
        const cmdInput = row.querySelector('[data-action-field="command"]');
        const actionId = idInput.value.trim();
        const actionName = nameInput.value.trim();
        const actionCmd = cmdInput.value.trim();
        if (!actionId && !actionName && !actionCmd) continue;
        if (!/^[A-Za-z0-9_-]{1,64}$/.test(actionId)) {
          toastError('Aktions-ID muss 1–64 Zeichen lang sein und darf nur Buchstaben, Ziffern, _ und - enthalten.');
          idInput.focus();
          return false;
        }
        if (['snapshot', 'pause', 'resume'].includes(actionId)) {
          toastError(`Die Aktions-ID „${actionId}“ ist für eine eingebaute Aktion reserviert.`);
          idInput.focus();
          return false;
        }
        if (seenIds.has(actionId)) {
          toastError(`Aktions-ID „${actionId}“ ist doppelt vergeben.`);
          idInput.focus();
          return false;
        }
        seenIds.add(actionId);
        if (!actionName || actionName.length > 100) {
          toastError('Bitte für jede Aktion einen Anzeigenamen (1–100 Zeichen) angeben.');
          nameInput.focus();
          return false;
        }
        if (!actionCmd || actionCmd.length > 1024) {
          toastError('Bitte für jede Aktion einen Befehl (1–1024 Zeichen) angeben.');
          cmdInput.focus();
          return false;
        }
      }
    }
    return true;
  }

  async function refreshCameraAfterSave(fallback) {
    let latest = fallback || cam;
    for (let attempt = 0; attempt < 5; attempt += 1) {
      try {
        const fresh = await api(`/cameras/${encodeURIComponent(id)}`);
        const candidate = Array.isArray(fresh) ? fresh[0] : (fresh?.camera || fresh);
        if (candidate) latest = candidate;
      } catch {
        // Transient during ustreamer restart: keep last known config without a toast.
      }
      if (destroyed) return latest;
      const settled = normalizeCamera(latest);
      if (settled.enabled === false || settled.state?.online !== false) return latest;
      if (attempt < 4) {
        const delay = Math.min(2000, 400 * (2 ** attempt));
        await new Promise((resolve) => setTimeout(resolve, delay));
      }
    }
    return latest;
  }

  saveBtn.addEventListener('click', async () => {
    if (saving || !validateBeforeSave()) return;
    saving = true;
    setBusy(saveBtn, true);
    discardBtn.disabled = true;
    const payload = scrapeForm();
    try {
      const result = await api(`/cameras/${encodeURIComponent(id)}`, { method: 'PUT', body: payload });
      let updated = result?.camera || (result && typeof result === 'object' && 'streaming' in result ? result : null);
      updated = await refreshCameraAfterSave(updated || cam);
      if (destroyed) return;
      cam = normalizeCamera(updated);
      titleEl.textContent = cam.name || `Kamera ${cam.id}`;
      statusEl.innerHTML = statusBadgeHtml(cam);
      saving = false;
      setBusy(saveBtn, false);
      mountTab({ resetBaseline: true });
      toastSuccess('Einstellungen wurden gespeichert.');
    } catch (err) {
      saving = false;
      setBusy(saveBtn, false);
      updateDirty();
      if (err instanceof ApiError && err.status === 403) toastError('Keine Berechtigung zum Speichern.');
      else toastError(err?.message || 'Speichern fehlgeschlagen.');
    }
  });

  discardBtn.addEventListener('click', () => {
    if (saving) return;
    mountTab();
    toastInfo('Änderungen verworfen.');
  });

  testBtn.addEventListener('click', async () => {
    setBusy(testBtn, true);
    try {
      const result = await api(`/cameras/${encodeURIComponent(id)}/test`, { method: 'POST', timeout: 30000 });
      const message = result?.message || (result?.ok === false ? 'Verbindungstest fehlgeschlagen.' : 'Verbindung erfolgreich.');
      if (result?.ok === false) toastError(message);
      else toastSuccess(message);
    } catch (err) {
      toastError(err?.message || 'Verbindungstest fehlgeschlagen.');
    } finally {
      setBusy(testBtn, false);
    }
  });

  const beforeUnload = (event) => {
    if (!dirty) return;
    event.preventDefault();
    event.returnValue = '';
  };
  window.addEventListener('beforeunload', beforeUnload);

  setNavigationGuard(async () => {
    if (!dirty || saving) return true;
    return confirmDialog({
      title: 'Ungespeicherte Änderungen',
      message: 'Es gibt ungespeicherte Änderungen. Möchtest du die Seite verlassen und die Änderungen verwerfen?',
      confirmText: 'Verwerfen & verlassen',
      cancelText: 'Weiter bearbeiten',
      danger: true,
    });
  });

  mountTab();

  return {
    node,
    title: `Einstellungen · ${cam.name || cam.id}`,
    context: { section: 'Kameras', detail: cam.name || `Kamera ${cam.id}` },
    cleanup() {
      destroyed = true;
      window.removeEventListener('beforeunload', beforeUnload);
      setNavigationGuard(null);
    },
  };
}
