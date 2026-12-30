// Cameras overview page (/cameras): cards, add modal with device discovery, test, delete, enable toggle.
import { el, esc, setBusy, emptyStateHtml, uid, iconHtml, loadImageWithRetry } from '../dom.js';
import { icon } from '../icons.js';
import { api, ApiError } from '../api.js';
import { openDialog, confirmDialog } from '../dialog.js';
import { toastSuccess, toastError, toastInfo } from '../toast.js';
import { fmtRelative, fmtDateTime } from '../format.js';

const TYPE_LABELS = { local: 'Lokale Kamera (V4L2)', netcam: 'Netzwerkkamera (RTSP/HTTP)', mjpeg: 'MJPEG-Stream' };
const TYPE_SHORT = { local: 'Lokal', netcam: 'Netzwerk', mjpeg: 'MJPEG' };

function snapshotPreviewUrl(cam) {
  const base = cam?.urls?.snapshot_url || cam?.urls?.snapshot || `/api/v1/cameras/${encodeURIComponent(cam.id)}/snapshot.jpg`;
  const sep = base.includes('?') ? '&' : '?';
  return `${base}${sep}width=640&height=360&t=${Date.now()}`;
}

function toCameraPayload(cam) {
  const payload = JSON.parse(JSON.stringify(cam));
  delete payload.state;
  delete payload.urls;
  const strip = (obj) => {
    if (Array.isArray(obj)) { obj.forEach(strip); return; }
    if (obj && typeof obj === 'object') {
      for (const key of Object.keys(obj)) {
        if (key.endsWith('_set')) delete obj[key];
        else strip(obj[key]);
      }
    }
  };
  strip(payload);
  return payload;
}

function stateBadge(cam) {
  const s = cam.state || {};
  if (!cam.enabled) return '<span class="badge badge-muted">Deaktiviert</span>';
  if (s.online === false) return '<span class="badge badge-danger"><span class="status-dot offline"></span>Offline</span>';
  if (s.motion) return '<span class="badge badge-motion"><span class="status-dot motion"></span>Bewegung</span>';
  return '<span class="badge badge-success"><span class="status-dot online"></span>Online</span>';
}

function cardHtml(cam, isAdmin) {
  const s = cam.state || {};
  const typeLabel = TYPE_SHORT[cam.type] || cam.type || 'Kamera';
  const metaParts = [typeLabel];
  if (cam.resolution) metaParts.push(cam.resolution);
  if (cam.framerate) metaParts.push(`${cam.framerate} fps`);
  if (cam.type === 'local' && cam.device) metaParts.push(cam.device);
  if (cam.type !== 'local' && cam.source_url) metaParts.push(cam.source_url);
  return `
    <article class="camera-card" data-camera-card="${esc(cam.id)}">
      <div class="camera-card-media">
        <img alt="Vorschaubild ${esc(cam.name || '')}" loading="lazy" data-card-img>
        <div class="media-fallback" data-card-fallback hidden>${icon('camera')}</div>
        <span class="card-badge-tl">${stateBadge(cam)}</span>
        <span class="card-badge-tr">${cam.admin_only ? `<span class="badge badge-accent">${icon('lock')}Nur Admin</span>` : ''}</span>
      </div>
      <div class="camera-card-body">
        <div class="camera-card-title">${icon('camera')}<span>${esc(cam.name || `Kamera ${cam.id}`)}</span></div>
        <div class="camera-card-meta">
          ${metaParts.map((p) => `<span class="chip">${esc(p)}</span>`).join('')}
        </div>
        ${s.paused ? `<div class="text-xs" style="color:var(--motion)">Bewegungserkennung pausiert</div>` : ''}
        ${s.recording ? `<div class="text-xs" style="color:var(--danger)">Aufnahme aktiv</div>` : ''}
        ${s.last_error ? `<div class="text-xs" style="color:var(--danger);overflow-wrap:anywhere">${esc(s.last_error)}</div>` : ''}
        ${s.last_motion_at ? `<div class="text-xs muted">Letzte Bewegung: ${esc(fmtRelative(s.last_motion_at))}</div>` : ''}
      </div>
      <div class="camera-card-actions">
        <a class="btn btn-sm btn-primary" href="/live/${encodeURIComponent(cam.id)}">${icon('video')}<span>Live</span></a>
        ${isAdmin ? `<a class="btn btn-sm" href="/cameras/${encodeURIComponent(cam.id)}/general">${icon('settings')}<span>Einstellungen</span></a>` : ''}
        ${isAdmin ? `<button type="button" class="btn btn-sm" data-card-action="test" data-id="${esc(cam.id)}">${icon('beaker')}<span>Test</span></button>` : ''}
        ${isAdmin ? `<button type="button" class="btn btn-sm btn-ghost" data-card-action="toggle" data-id="${esc(cam.id)}" aria-pressed="${cam.enabled ? 'true' : 'false'}" title="${cam.enabled ? 'Kamera deaktivieren' : 'Kamera aktivieren'}">${icon(cam.enabled ? 'pause' : 'play')}<span>${cam.enabled ? 'Pausieren' : 'Aktivieren'}</span></button>` : ''}
        ${isAdmin ? `<span class="grow-spacer"></span><button type="button" class="btn btn-sm btn-icon btn-danger" data-card-action="delete" data-id="${esc(cam.id)}" aria-label="${esc(cam.name || 'Kamera')} löschen" title="Kamera löschen">${icon('trash')}</button>` : ''}
      </div>
    </article>`;
}

async function openAddCameraDialog({ onCreated }) {
  const p = uid('addcam');
  const content = el(`
    <form class="stack-4" id="${p}-form" novalidate>
      <div class="form-grid">
        <div class="field">
          <label class="field-label" for="${p}-name">Name <span class="req" aria-hidden="true">*</span></label>
          <input class="input" id="${p}-name" name="name" type="text" placeholder="z. B. Wohnzimmer" required maxlength="80" autocomplete="off">
          <div class="field-error" aria-live="polite"></div>
        </div>
        <div class="field">
          <label class="field-label" for="${p}-type">Kamera-Typ</label>
          <select class="select" id="${p}-type" name="type">
            <option value="local">Lokale Kamera (V4L2 / ustreamer)</option>
            <option value="netcam">Netzwerkkamera (RTSP / HTTP)</option>
            <option value="mjpeg">MJPEG-Stream (URL)</option>
          </select>
        </div>
        <label class="checkbox-row"><input type="checkbox" name="enabled" checked><span class="checkbox-text"><span class="checkbox-title">Kamera aktiviert</span></span></label>
        <label class="checkbox-row"><input type="checkbox" name="admin_only"><span class="checkbox-text"><span class="checkbox-title">Nur für Administratoren</span><span class="checkbox-hint">Für Gäste in Live-Ansicht und Medien ausgeblendet.</span></span></label>
      </div>

      <div class="form-section" data-type-group="local">
        <div class="form-section-title">Lokales Gerät</div>
        <div class="discover-row">
          <div class="field grow">
            <label class="field-label" for="${p}-device">Gerät</label>
            <select class="select" id="${p}-device-select" name="device_select" disabled>
              <option value="">Geräte werden erkannt …</option>
            </select>
          </div>
          <button type="button" class="btn" data-action="discover" title="V4L2-Geräte suchen">${icon('refresh')}<span>Suchen</span></button>
        </div>
        <div class="field" data-manual-device hidden>
          <label class="field-label" for="${p}-device">Gerätepfad (manuell)</label>
          <input class="input mono" id="${p}-device" name="device" type="text" placeholder="/dev/video0" autocomplete="off">
        </div>
        <div class="field" data-format-field hidden>
          <label class="field-label" for="${p}-format">Auflösung &amp; Bildrate (Gerät)</label>
          <select class="select" id="${p}-format" name="format_select"></select>
          <div class="field-hint">Wähle ein unterstütztes Format oder passe Auflösung/Bildrate unten manuell an.</div>
        </div>
        <div class="form-grid">
          <div class="field">
            <label class="field-label" for="${p}-resolution">Auflösung</label>
            <input class="input" id="${p}-resolution" name="resolution" type="text" placeholder="1280x720" autocomplete="off">
          </div>
          <div class="field">
            <label class="field-label" for="${p}-framerate">Bildrate (fps)</label>
            <input class="input" id="${p}-framerate" name="framerate" type="number" min="1" max="120" step="1" placeholder="15">
          </div>
          <div class="field">
            <label class="field-label" for="${p}-rotation">Rotation</label>
            <select class="select" id="${p}-rotation" name="rotation">
              <option value="0">0° (normal)</option>
              <option value="90">90°</option>
              <option value="180">180°</option>
              <option value="270">270°</option>
            </select>
          </div>
        </div>
      </div>

      <div class="form-section" data-type-group="remote" hidden>
        <div class="form-section-title">Quelle</div>
        <div class="form-grid">
          <div class="field span-2">
            <label class="field-label" for="${p}-source-url">Quell-URL <span class="req" aria-hidden="true">*</span></label>
            <input class="input mono" id="${p}-source-url" name="source_url" type="text" placeholder="rtsp://192.0.2.50:554/stream1 oder http://…/video.mjpg" autocomplete="off">
            <div class="field-error" aria-live="polite"></div>
          </div>
          <div class="field">
            <label class="field-label" for="${p}-source-username">Benutzername (Quelle)</label>
            <input class="input" id="${p}-source-username" name="source_username" type="text" autocomplete="off" placeholder="optional">
          </div>
          <div class="field">
            <label class="field-label" for="${p}-source-password">Passwort (Quelle)</label>
            <input class="input" id="${p}-source-password" name="source_password" type="password" autocomplete="new-password" placeholder="optional">
          </div>
          <div class="field span-2">
            <label class="field-label" for="${p}-source-extra">Zusätzliche Quell-Optionen</label>
            <input class="input mono" id="${p}-source-extra" name="source_extra" type="text" placeholder="z. B. -rtsp_transport tcp" autocomplete="off">
          </div>
        </div>
      </div>

      <div class="alert" data-test-result hidden role="status"></div>
    </form>`);

  const footer = el(`
    <div class="flex wrap" style="justify-content:space-between;width:100%;gap:8px">
      <button type="button" class="btn" data-action="test">${icon('beaker')}<span>Verbindung testen</span></button>
      <div class="flex wrap" style="gap:8px">
        <button type="button" class="btn btn-ghost" data-dialog-close>Abbrechen</button>
        <button type="button" class="btn btn-primary" data-action="save">${icon('save')}<span>Kamera speichern</span></button>
      </div>
    </div>`);

  const dlg = openDialog({
    title: 'Kamera hinzufügen',
    iconName: 'plus',
    size: 'lg',
    content,
    footer,
  });

  const form = content.matches('form') ? content : content.querySelector('form');
  const typeSelect = form.elements.type;
  const localGroup = content.querySelector('[data-type-group="local"]');
  const remoteGroup = content.querySelector('[data-type-group="remote"]');
  const deviceSelect = form.elements.device_select;
  const manualWrap = content.querySelector('[data-manual-device]');
  const manualDeviceInput = form.elements.device;
  const formatField = content.querySelector('[data-format-field]');
  const formatSelect = form.elements.format_select;
  const resolutionInput = form.elements.resolution;
  const framerateInput = form.elements.framerate;
  const testResult = content.querySelector('[data-test-result]');
  const testBtn = footer.querySelector('[data-action="test"]');
  const saveBtn = footer.querySelector('[data-action="save"]');
  let devices = [];

  const updateTypeGroups = () => {
    const isLocal = typeSelect.value === 'local';
    localGroup.hidden = !isLocal;
    remoteGroup.hidden = isLocal;
  };

  const updateManualDevice = () => {
    const isManual = !devices.length || deviceSelect.value === '__manual__';
    manualWrap.hidden = !isManual;
    if (isManual) manualDeviceInput.required = true;
    else manualDeviceInput.required = false;
  };

  const formatResolution = (fmt) => (fmt && fmt.width && fmt.height ? `${fmt.width}x${fmt.height}` : '');

  const applyDevice = (device) => {
    if (!device) return;
    const formats = Array.isArray(device.formats) ? device.formats : [];
    if (formats.length) {
      formatField.hidden = false;
      formatSelect.innerHTML = formats.map((fmt, idx) => {
        const res = formatResolution(fmt);
        const fps = fmt?.framerate;
        const label = [res, fps ? `${fps} fps` : ''].filter(Boolean).join(' · ') || `Format ${idx + 1}`;
        return `<option value="${idx}">${esc(label)}</option>`;
      }).join('');
      applyFormat(formats[0]);
    } else {
      formatField.hidden = true;
    }
  };

  const applyFormat = (fmt) => {
    if (!fmt) return;
    const res = formatResolution(fmt);
    if (res) resolutionInput.value = res;
    if (fmt.framerate !== undefined && fmt.framerate !== null && fmt.framerate !== '') framerateInput.value = String(fmt.framerate);
  };

  async function discover() {
    deviceSelect.disabled = true;
    deviceSelect.innerHTML = '<option value="">Geräte werden erkannt …</option>';
    formatField.hidden = true;
    manualWrap.hidden = true;
    try {
      const data = await api('/discover/devices');
      devices = Array.isArray(data) ? data : (data?.devices || []);
      if (devices.length) {
        deviceSelect.innerHTML = devices.map((dev) => `<option value="${esc(dev.id)}">${esc(dev.name || dev.id)} (${esc(dev.id)})</option>`).join('')
          + '<option value="__manual__">Manuell eingeben …</option>';
        deviceSelect.disabled = false;
        applyDevice(devices[0]);
      } else {
        deviceSelect.innerHTML = '<option value="">Keine Geräte gefunden</option>';
        deviceSelect.disabled = true;
        manualDeviceInput.value = '/dev/video0';
      }
    } catch (err) {
      devices = [];
      deviceSelect.innerHTML = '<option value="">Geräteerkennung fehlgeschlagen</option>';
      deviceSelect.disabled = true;
      manualDeviceInput.value = manualDeviceInput.value || '/dev/video0';
      if (!(err instanceof ApiError) || err.status !== 403) {
        toastInfo('Geräteerkennung nicht verfügbar – Gerät manuell eingeben.');
      }
    }
    updateManualDevice();
  }

  const collect = () => {
    const type = typeSelect.value;
    const payload = {
      name: form.elements.name.value.trim(),
      enabled: form.elements.enabled.checked,
      admin_only: form.elements.admin_only.checked,
      type,
    };
    if (type === 'local') {
      const manual = !devices.length || deviceSelect.value === '__manual__';
      payload.device = manual ? manualDeviceInput.value.trim() : deviceSelect.value;
      payload.resolution = resolutionInput.value.trim() || '1280x720';
      payload.framerate = Number(framerateInput.value) || 15;
      payload.rotation = Number(form.elements.rotation.value) || 0;
    } else {
      payload.source_url = form.elements.source_url.value.trim();
      payload.source_username = form.elements.source_username.value.trim();
      const pass = form.elements.source_password.value;
      if (pass) payload.source_password = pass;
      payload.source_extra = form.elements.source_extra.value.trim();
    }
    return payload;
  };

  const validate = () => {
    let ok = true;
    const nameField = form.elements.name.closest('.field');
    nameField.classList.remove('has-error');
    nameField.querySelector('.field-error').textContent = '';
    if (!form.elements.name.value.trim()) {
      nameField.classList.add('has-error');
      nameField.querySelector('.field-error').textContent = 'Bitte einen Namen für die Kamera eingeben.';
      ok = false;
    }
    if (typeSelect.value === 'local') {
      const manual = !devices.length || deviceSelect.value === '__manual__';
      if (manual && !manualDeviceInput.value.trim()) {
        manualDeviceInput.closest('.field').classList.add('has-error');
        toastError('Bitte ein Gerät oder einen Gerätepfad angeben.');
        ok = false;
      }
    } else {
      const urlField = form.elements.source_url.closest('.field');
      urlField.classList.remove('has-error');
      urlField.querySelector('.field-error').textContent = '';
      const url = form.elements.source_url.value.trim();
      if (!url) {
        urlField.classList.add('has-error');
        urlField.querySelector('.field-error').textContent = 'Bitte eine Quell-URL angeben.';
        ok = false;
      } else if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(url) && !url.startsWith('/')) {
        urlField.classList.add('has-error');
        urlField.querySelector('.field-error').textContent = 'URL muss mit einem Schema beginnen (z. B. rtsp:// oder http://).';
        ok = false;
      }
    }
    return ok;
  };

  const showTestResult = (ok, message) => {
    testResult.hidden = false;
    testResult.className = `alert ${ok ? 'alert-success' : 'alert-danger'}`;
    testResult.innerHTML = `${icon(ok ? 'checkCircle' : 'alertCircle')}<div class="grow">${esc(message || (ok ? 'Verbindung erfolgreich.' : 'Test fehlgeschlagen.'))}</div>`;
  };

  typeSelect.addEventListener('change', () => {
    updateTypeGroups();
    testResult.hidden = true;
  });
  deviceSelect.addEventListener('change', () => {
    updateManualDevice();
    if (deviceSelect.value === '__manual__') {
      manualDeviceInput.focus();
      return;
    }
    const dev = devices.find((d) => d.id === deviceSelect.value);
    applyDevice(dev);
  });
  formatSelect.addEventListener('change', () => {
    const dev = devices.find((d) => d.id === deviceSelect.value);
    const formats = dev?.formats || [];
    applyFormat(formats[Number(formatSelect.value)]);
  });
  form.addEventListener('input', () => { testResult.hidden = true; });

  content.querySelector('[data-action="discover"]').addEventListener('click', discover);

  testBtn.addEventListener('click', async () => {
    if (!validate()) return;
    testResult.hidden = true;
    setBusy(testBtn, true);
    try {
      const result = await api('/cameras/test', { method: 'POST', body: collect(), timeout: 30000 });
      showTestResult(result?.ok !== false, result?.message || 'Verbindung erfolgreich.');
    } catch (err) {
      showTestResult(false, err?.message || 'Verbindungstest fehlgeschlagen.');
    } finally {
      setBusy(testBtn, false);
    }
  });

  saveBtn.addEventListener('click', async () => {
    if (!validate()) return;
    setBusy(saveBtn, true);
    try {
      await api('/cameras', { method: 'POST', body: collect() });
      dlg.close('created');
      toastSuccess('Kamera wurde hinzugefügt.');
      onCreated();
    } catch (err) {
      setBusy(saveBtn, false);
      showTestResult(false, err?.message || 'Kamera konnte nicht gespeichert werden.');
    }
  });

  updateTypeGroups();
  discover();
  requestAnimationFrame(() => form.elements.name.focus());
}

export async function render(ctx) {
  const isAdmin = ctx.isAdmin;
  const signal = ctx.signal;
  const node = el(`
    <div>
      <div class="page-header">
        <div class="page-heading">
          <h1 class="page-title">Kameras</h1>
          <p class="page-subtitle">Kameras verwalten, Verbindungen testen und Einstellungen öffnen.</p>
        </div>
        <div class="page-actions">
          <button type="button" class="btn" data-action="refresh">${icon('refresh')}<span>Aktualisieren</span></button>
          ${isAdmin ? `<button type="button" class="btn btn-primary" data-action="add">${icon('plus')}<span>Kamera hinzufügen</span></button>` : ''}
        </div>
      </div>
      ${isAdmin ? '' : `<div class="alert alert-info" style="margin-bottom:16px">${icon('lock')}<div>Nur-Lese-Zugriff: Kameras können von Administratoren hinzugefügt, bearbeitet oder gelöscht werden.</div></div>`}
      <div data-cameras-content>
        <div class="camera-card-grid">
          <div class="skeleton skeleton-card" style="height:300px"></div>
          <div class="skeleton skeleton-card" style="height:300px"></div>
        </div>
      </div>
    </div>`);

  const content = node.querySelector('[data-cameras-content]');
  let cameras = [];
  let destroyed = false;

  function renderList() {
    if (!cameras.length) {
      content.innerHTML = emptyStateHtml({
        iconName: 'camera',
        title: 'Noch keine Kameras',
        text: isAdmin
          ? 'Richte eine lokale V4L2-Kamera, eine Netzwerkkamera oder einen MJPEG-Stream ein.'
          : 'Es sind noch keine Kameras freigegeben.',
        actionHtml: isAdmin ? `<button type="button" class="btn btn-primary" data-action="add">${icon('plus')}<span>Kamera hinzufügen</span></button>` : '',
      });
      return;
    }
    content.innerHTML = `<div class="camera-card-grid">${cameras.map((cam) => cardHtml(cam, isAdmin)).join('')}</div>`;
    content.querySelectorAll('[data-card-img]').forEach((img) => {
      const card = img.closest('[data-camera-card]');
      const cam = cameras.find((c) => String(c.id) === card?.dataset.cameraCard) || { id: card?.dataset.cameraCard };
      const fallback = img.parentElement?.querySelector('[data-card-fallback]');
      loadImageWithRetry(img, () => snapshotPreviewUrl(cam), {
        attempts: cam.enabled !== false ? 4 : 1,
        baseDelayMs: 400,
        onLoad: () => { img.hidden = false; if (fallback) fallback.hidden = true; },
        onError: () => { img.hidden = true; if (fallback) fallback.hidden = false; },
      });
    });
  }

  async function load() {
    try {
      const data = await api('/cameras', { signal });
      if (destroyed) return;
      cameras = Array.isArray(data) ? data : (data?.cameras || []);
      renderList();
    } catch (err) {
      if (err?.name === 'AbortError' || destroyed) return;
      throw err;
    }
  }

  const openAdd = () => openAddCameraDialog({ onCreated: () => { load(); } });

  node.addEventListener('click', async (event) => {
    const actionBtn = event.target instanceof Element ? event.target.closest('[data-action]') : null;
    if (actionBtn) {
      if (actionBtn.dataset.action === 'add') openAdd();
      else if (actionBtn.dataset.action === 'refresh') {
        setBusy(actionBtn, true);
        await load().finally(() => setBusy(actionBtn, false));
      }
      return;
    }
    const cardBtn = event.target instanceof Element ? event.target.closest('[data-card-action]') : null;
    if (!cardBtn) return;
    const id = cardBtn.dataset.id;
    const cam = cameras.find((c) => String(c.id) === String(id));
    if (!cam) return;
    const action = cardBtn.dataset.cardAction;

    if (action === 'test') {
      setBusy(cardBtn, true);
      try {
        const result = await api(`/cameras/${encodeURIComponent(id)}/test`, { method: 'POST', timeout: 30000 });
        const message = result?.message || (result?.ok === false ? 'Verbindungstest fehlgeschlagen.' : 'Verbindung erfolgreich.');
        if (result?.ok === false) toastError(message);
        else toastSuccess(message);
      } catch (err) {
        toastError(err?.message || 'Verbindungstest fehlgeschlagen.');
      } finally {
        setBusy(cardBtn, false);
      }
    } else if (action === 'toggle') {
      cardBtn.disabled = true;
      try {
        const payload = toCameraPayload(cam);
        payload.enabled = !cam.enabled;
        await api(`/cameras/${encodeURIComponent(id)}`, { method: 'PUT', body: payload });
        toastSuccess(cam.enabled ? 'Kamera deaktiviert.' : 'Kamera aktiviert.');
        await load();
      } catch (err) {
        cardBtn.disabled = false;
        toastError(err?.message || 'Status konnte nicht geändert werden.');
      }
    } else if (action === 'delete') {
      const confirmed = await confirmDialog({
        title: 'Kamera löschen?',
        message: `„${cam.name || cam.id}“ wird dauerhaft entfernt. Bereits gespeicherte Medien bleiben auf der Festplatte erhalten.`,
        confirmText: 'Kamera löschen',
        danger: true,
      });
      if (!confirmed) return;
      cardBtn.disabled = true;
      try {
        await api(`/cameras/${encodeURIComponent(id)}`, { method: 'DELETE' });
        toastSuccess('Kamera wurde gelöscht.');
        await load();
      } catch (err) {
        cardBtn.disabled = false;
        toastError(err?.message || 'Kamera konnte nicht gelöscht werden.');
      }
    }
  });

  await load();

  return {
    node,
    title: 'Kameras',
    context: { section: 'Kameras', detail: `${cameras.length} Kamera${cameras.length === 1 ? '' : 's'}` },
    cleanup() {
      destroyed = true;
    },
  };
}
