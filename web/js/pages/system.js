// System page (/system): live stats dashboard, logs, backup/restore, settings,
// API keys, auth settings, password change, manifest & security warnings.
import { el, esc, setBusy, emptyStateHtml } from '../dom.js';
import { icon } from '../icons.js';
import { api, downloadPost } from '../api.js';
import { refreshMe } from '../session.js';
import { confirmDialog } from '../dialog.js';
import { toastSuccess, toastError, toastInfo } from '../toast.js';
import { fmtBytes, fmtPercent, fmtNumber, fmtUptime, fmtDateTime, fmtRelative, fmtTime } from '../format.js';
import { sparklineHtml } from '../islands/system-widget.js';
import { createApiKeysPanel } from '../islands/apikeys.js';

const MAX_HISTORY = 60;
const MAX_RESTORE_BYTES = 8 * 1024 * 1024;

function meterClass(percent) {
  if (percent >= 90) return 'meter meter-danger';
  if (percent >= 75) return 'meter meter-warn';
  return 'meter';
}

function alertHtml(type, iconName, text) {
  return `<div class="alert alert-${type}">${icon(iconName)}<div class="grow">${text}</div></div>`;
}

export async function render(ctx) {
  const me = ctx.me || {};
  const isAdmin = ctx.isAdmin;
  const signal = ctx.signal;
  const authEnabled = me.auth_enabled !== false;

  const node = el(`
    <div>
      <div class="page-header">
        <div class="page-heading">
          <h1 class="page-title">System</h1>
          <p class="page-subtitle">Systemwerte, Protokolle, Sicherung, Zugriffsschutz und Host-Informationen.</p>
        </div>
        <div class="page-actions">
          <span class="badge" data-health-badge>${icon('activity')}<span data-health-text>Prüfe …</span></span>
          <button type="button" class="btn" data-action="refresh-stats">${icon('refresh')}<span>Aktualisieren</span></button>
        </div>
      </div>

      <div data-security-warning style="margin-bottom:16px"></div>

      <div class="system-grid">
        <section class="card span-2" aria-labelledby="sys-dashboard-title">
          <div class="card-header">
            <div>
              <h2 class="card-title" id="sys-dashboard-title">${icon('activity')}<span>Live-Systemwerte</span></h2>
              <div class="card-subtitle">CPU, Arbeitsspeicher, GPU und Speicher – alle 2 Sekunden aktualisiert.</div>
            </div>
            <span class="text-xs muted" data-stat-updated>–</span>
          </div>
          <div class="card-body">
            <div class="dash-vitals">
              <div class="dash-vital" data-vital-card="cpu">
                <div class="dash-vital-head">
                  <span class="dash-vital-label">${icon('cpu')}CPU</span>
                  <span class="text-xs muted" data-stat="cpu-temp">–</span>
                </div>
                <div class="dash-vital-value" data-stat="cpu-value">–</div>
                <div class="${meterClass(0)}" data-stat-meter="cpu"><span style="width:0%"></span></div>
                <div class="dash-vital-sub">Last (1m): <span data-stat="cpu-load">–</span></div>
                <div class="sparkline" data-spark="cpu"></div>
              </div>
              <div class="dash-vital" data-vital-card="ram">
                <div class="dash-vital-head">
                  <span class="dash-vital-label">${icon('ram')}Arbeitsspeicher</span>
                  <span class="text-xs muted" data-stat="ram-detail">–</span>
                </div>
                <div class="dash-vital-value" data-stat="ram-value">–</div>
                <div class="${meterClass(0)}" data-stat-meter="ram"><span style="width:0%"></span></div>
                <div class="dash-vital-sub">Belegt / Gesamt</div>
                <div class="sparkline ram" data-spark="ram"></div>
              </div>
              <div class="dash-vital" data-vital-card="gpu">
                <div class="dash-vital-head">
                  <span class="dash-vital-label">${icon('gpu')}GPU</span>
                  <span class="text-xs muted" data-stat="gpu-temp">–</span>
                </div>
                <div class="dash-vital-value" data-stat="gpu-value">–</div>
                <div class="${meterClass(0)}" data-stat-meter="gpu"><span style="width:0%"></span></div>
                <div class="dash-vital-sub" data-stat="gpu-detail">Nicht erkannt</div>
                <div class="sparkline gpu" data-spark="gpu"></div>
              </div>
              <div class="dash-vital" data-vital-card="disk">
                <div class="dash-vital-head">
                  <span class="dash-vital-label">${icon('hardDrive')}Speicher <span class="text-xs muted" data-stat="disk-mount"></span></span>
                  <span class="text-xs muted" data-stat="disk-detail">–</span>
                </div>
                <div class="dash-vital-value" data-stat="disk-value">–</div>
                <div class="${meterClass(0)}" data-stat-meter="disk"><span style="width:0%"></span></div>
                <div class="dash-vital-sub">Medien- und Systempartition</div>
              </div>
            </div>
            <hr class="form-divider">
            <div class="dash-meta-grid">
              <div class="dash-meta"><span class="label">Host-Laufzeit</span><span class="value" data-stat="host-uptime">–</span></div>
              <div class="dash-meta"><span class="label">Hub-Laufzeit</span><span class="value" data-stat="hub-uptime">–</span></div>
              <div class="dash-meta"><span class="label">Server-Name</span><span class="value" data-info="server_name">–</span></div>
              <div class="dash-meta"><span class="label">Version</span><span class="value" data-info="version">–</span></div>
              <div class="dash-meta"><span class="label">Kameras</span><span class="value" data-info="camera_count">–</span></div>
              <div class="dash-meta"><span class="label">Sprache</span><span class="value" data-info="language">–</span></div>
              <div class="dash-meta"><span class="label">Zeitzone</span><span class="value" data-info="timezone">–</span></div>
              <div class="dash-meta"><span class="label">Letzte Aktualisierung</span><span class="value" data-info="generated">–</span></div>
            </div>
            <div class="alert alert-danger" data-stats-error hidden style="margin-top:14px"></div>
          </div>
        </section>

        <div data-admin-sections class="system-grid-contents" style="display:contents"></div>
      </div>
    </div>`);

  const healthBadge = node.querySelector('[data-health-badge]');
  const healthText = node.querySelector('[data-health-text]');
  const securityWarning = node.querySelector('[data-security-warning]');
  const adminSections = node.querySelector('[data-admin-sections]');
  const statsError = node.querySelector('[data-stats-error]');
  const refreshStatsBtn = node.querySelector('[data-action="refresh-stats"]');
  const qStat = (name) => node.querySelector(`[data-stat="${name}"]`);
  const qInfo = (name) => node.querySelector(`[data-info="${name}"]`);

  let destroyed = false;
  let statsTimer = null;
  const history = { cpu: [], ram: [], gpu: [] };
  let lastStats = null;
  let settings = null;
  let logs = [];
  let currentLogName = '';
  let currentLines = 200;
  let authSettings = null;
  let apiKeysPanel = null;

  if (!authEnabled) {
    securityWarning.innerHTML = alertHtml('danger', 'shieldOff', `<strong>Authentifizierung ist ausgeschaltet.</strong> Jeder im Netzwerk hat derzeit vollen Administratorzugriff. Aktiviere die Authentifizierung unten im Bereich <a href="#auth">Authentifizierung</a>, sobald möglich.`);
  }

  // ---------- Stats ----------
  function setMeter(key, percent) {
    const meter = node.querySelector(`[data-stat-meter="${key}"]`);
    if (!meter) return;
    meter.className = meterClass(percent || 0);
    meter.querySelector('span').style.width = `${Math.max(0, Math.min(100, Number(percent) || 0))}%`;
  }

  function pushSpark(key, value) {
    if (!Number.isFinite(value)) return;
    const arr = history[key];
    arr.push(value);
    if (arr.length > MAX_HISTORY) arr.shift();
    const holder = node.querySelector(`[data-spark="${key}"]`);
    if (holder) holder.innerHTML = sparklineHtml(arr, '', 240, 42);
  }

  function applyStats(stats) {
    lastStats = stats;
    statsError.hidden = true;
    const cpu = stats?.cpu || {};
    const mem = stats?.memory || {};
    const gpu = stats?.gpu || null;
    const disk = stats?.disk || {};

    const cpuUsage = Number(cpu.usage_percent);
    const ramUsage = Number(mem.usage_percent);
    const gpuUsage = gpu ? Number(gpu.usage_percent) : null;
    const diskUsage = Number(disk.usage_percent);

    qStat('cpu-value').textContent = Number.isFinite(cpuUsage) ? fmtPercent(cpuUsage) : '–';
    qStat('cpu-temp').textContent = Number.isFinite(Number(cpu.temperature_c)) ? `${fmtNumber(cpu.temperature_c)} °C` : '–';
    qStat('cpu-load').textContent = Number.isFinite(Number(cpu.load_1m)) ? fmtNumber(cpu.load_1m) : '–';
    setMeter('cpu', cpuUsage);
    pushSpark('cpu', cpuUsage);

    qStat('ram-value').textContent = Number.isFinite(ramUsage) ? fmtPercent(ramUsage) : '–';
    qStat('ram-detail').textContent = `${fmtBytes(mem.used_bytes)} / ${fmtBytes(mem.total_bytes)}`;
    setMeter('ram', ramUsage);
    pushSpark('ram', ramUsage);

    const gpuCard = node.querySelector('[data-vital-card="gpu"]');
    if (gpuCard) gpuCard.hidden = !gpu;
    if (gpu) {
      qStat('gpu-value').textContent = Number.isFinite(gpuUsage) ? fmtPercent(gpuUsage) : '–';
      qStat('gpu-temp').textContent = Number.isFinite(Number(gpu.temperature_c)) ? `${fmtNumber(gpu.temperature_c)} °C` : '–';
      qStat('gpu-detail').textContent = gpu.name
        ? `${gpu.name}${gpu.memory_total_bytes ? ` · VRAM ${fmtBytes(gpu.memory_used_bytes)} / ${fmtBytes(gpu.memory_total_bytes)}` : ''}`
        : 'GPU erkannt';
      setMeter('gpu', gpuUsage);
      pushSpark('gpu', gpuUsage);
    }

    qStat('disk-value').textContent = Number.isFinite(diskUsage) ? fmtPercent(diskUsage) : '–';
    const diskFree = Number(disk.total_bytes) - Number(disk.used_bytes);
    qStat('disk-detail').textContent = `${fmtBytes(disk.used_bytes)} / ${fmtBytes(disk.total_bytes)}${Number.isFinite(diskFree) && diskFree > 0 ? ` · ${fmtBytes(diskFree)} frei` : ''}`;
    qStat('disk-mount').textContent = disk.mount ? `(${disk.mount})` : '';
    setMeter('disk', diskUsage);
    const warningPercent = Number(settings?.storage?.disk_warning_percent) || 90;
    if (Number.isFinite(diskUsage) && diskUsage >= warningPercent) {
      setMeter('disk', 100);
      const meterEl = node.querySelector('[data-stat-meter="disk"]');
      if (meterEl) meterEl.className = 'meter meter-danger';
    }

    qStat('host-uptime').textContent = Number.isFinite(Number(stats?.uptime_seconds)) ? fmtUptime(stats.uptime_seconds) : '–';
    node.querySelector('[data-stat-updated]').textContent = stats?.generated_at ? `Stand ${fmtTime(stats.generated_at, true)}` : 'Live';
    qInfo('generated').textContent = stats?.generated_at ? fmtDateTime(stats.generated_at) : '–';
  }

  let statsInFlight = false;
  async function loadStats() {
    if (destroyed || statsInFlight) return;
    statsInFlight = true;
    try {
      const stats = await api('/system/stats', { timeout: 8000 });
      if (destroyed) return;
      applyStats(stats);
    } catch (err) {
      if (destroyed) return;
      statsError.hidden = false;
      statsError.innerHTML = `${icon('alertCircle')}<div class="grow">${esc(err?.message || 'Systemwerte konnten nicht geladen werden.')}</div>`;
    } finally {
      statsInFlight = false;
    }
  }

  // ---------- Info / health / manifest ----------
  async function loadInfo() {
    try {
      const info = await api('/system/info', { signal });
      if (destroyed) return;
      qInfo('server_name').textContent = info?.server_name || '–';
      qInfo('version').textContent = info?.version || '–';
      qInfo('camera_count').textContent = info?.camera_count !== undefined ? String(info.camera_count) : '–';
      qInfo('language').textContent = info?.language || '–';
      qInfo('timezone').textContent = info?.timezone || '–';
      qStat('hub-uptime').textContent = Number.isFinite(Number(info?.uptime_seconds)) ? fmtUptime(info.uptime_seconds) : '–';
    } catch (err) {
      if (destroyed || err?.name === 'AbortError') return;
      qInfo('server_name').textContent = 'Nicht verfügbar';
    }
  }

  async function loadHealth() {
    try {
      const health = await api('/health', { timeout: 5000 });
      if (destroyed) return;
      const ok = health?.status === 'ok';
      healthText.textContent = ok ? 'Dienst erreichbar' : (health?.status || 'Unbekannt');
      healthBadge.className = `badge ${ok ? 'badge-success' : 'badge-danger'}`;
    } catch (err) {
      if (destroyed) return;
      healthText.textContent = 'Nicht erreichbar';
      healthBadge.className = 'badge badge-danger';
    }
  }

  // ---------- Manifest & feature matrix ----------
  function renderManifestCard(manifest) {
    const holder = node.querySelector('[data-manifest-body]');
    if (!holder) return;
    if (!manifest) {
      holder.innerHTML = alertHtml('warning', 'alertTriangle', 'Manifest konnte nicht geladen werden.');
      return;
    }
    const icons = Array.isArray(manifest.icons) ? manifest.icons : [];
    holder.innerHTML = `
      <div class="manifest-grid">
        <div class="manifest-item"><span class="k">Name</span><span class="v">${esc(manifest.name || '–')}</span></div>
        <div class="manifest-item"><span class="k">Kurzname</span><span class="v">${esc(manifest.short_name || '–')}</span></div>
        <div class="manifest-item"><span class="k">Anzeige-Modus</span><span class="v">${esc(manifest.display || '–')}</span></div>
        <div class="manifest-item"><span class="k">Start-URL</span><span class="v mono">${esc(manifest.start_url || '–')}</span></div>
        <div class="manifest-item"><span class="k">Theme-Farbe</span><span class="v"><span style="display:inline-block;width:12px;height:12px;border-radius:3px;background:${esc(manifest.theme_color || '#000')};vertical-align:-1px;margin-right:6px;border:1px solid var(--border)"></span><span class="mono">${esc(manifest.theme_color || '–')}</span></span></div>
        <div class="manifest-item"><span class="k">Hintergrund</span><span class="v"><span style="display:inline-block;width:12px;height:12px;border-radius:3px;background:${esc(manifest.background_color || '#000')};vertical-align:-1px;margin-right:6px;border:1px solid var(--border)"></span><span class="mono">${esc(manifest.background_color || '–')}</span></span></div>
        <div class="manifest-item" style="grid-column:1/-1"><span class="k">Beschreibung</span><span class="v" style="font-weight:500">${esc(manifest.description || '–')}</span></div>
        <div class="manifest-item" style="grid-column:1/-1"><span class="k">Icons (${icons.length})</span><span class="v" style="font-weight:500">${icons.length ? icons.map((ic) => `${esc(ic.sizes || '?')} (${esc(ic.type || '?')})`).join(', ') : '–'}</span></div>
      </div>
      <hr class="form-divider">
      <div class="field-label" style="margin-bottom:8px">v1-Funktionsumfang</div>
      <div class="feature-list">
        ${['Live-Streaming (MJPEG)', 'Bewegungserkennung & 32×18-Maske', 'Standbilder & Videos', 'Timelapse', 'Wochen-Zeitpläne', 'Webhook / Shell / E-Mail / Telegram', 'Upload FTP/FTPS/WebDAV', 'Medienarchiv mit ZIP', 'Backup & Restore', 'API-Schlüssel', 'Rollen Admin/Gast', 'Systemwerte & Logs'].map((f) => `<span class="chip">${icon('check')}${esc(f)}</span>`).join('')}
      </div>`;
  }

  async function loadManifest() {
    try {
      const manifest = await api('/manifest', { signal });
      if (destroyed) return;
      renderManifestCard(manifest);
    } catch (err) {
      if (destroyed || err?.name === 'AbortError') return;
      renderManifestCard(null);
    }
  }

  // ---------- Password change (any authenticated role incl. guest) ----------
  function passwordCardHtml() {
    return `
      <section class="card" data-password-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('key')}<span>Eigenes Passwort ändern</span></h2>
            <div class="card-subtitle">Gilt für das angemeldete Konto${me.user?.username ? ` „${esc(me.user.username)}“` : ''}. Andere Sitzungen werden abgemeldet.</div>
          </div>
        </div>
        <div class="card-body">
          <form class="stack-4" data-password-form novalidate>
            <div class="form-grid">
              <div class="field span-2">
                <label class="field-label" for="pw-current">Aktuelles Passwort</label>
                <input class="input" id="pw-current" name="current_password" type="password" autocomplete="current-password" required>
              </div>
              <div class="field">
                <label class="field-label" for="pw-new">Neues Passwort</label>
                <input class="input" id="pw-new" name="new_password" type="password" autocomplete="new-password" minlength="8" maxlength="128" required placeholder="8–128 Zeichen">
              </div>
              <div class="field">
                <label class="field-label" for="pw-confirm">Neues Passwort bestätigen</label>
                <input class="input" id="pw-confirm" name="confirm_password" type="password" autocomplete="new-password" minlength="8" maxlength="128" required>
              </div>
            </div>
            <div class="flex wrap">
              <button type="submit" class="btn btn-primary" data-password-submit>${icon('save')}<span>Passwort ändern</span></button>
            </div>
          </form>
        </div>
      </section>`;
  }

  function bindPasswordForm(root) {
    const form = root.querySelector('[data-password-form]');
    if (!form) return;
    const submitBtn = form.querySelector('[data-password-submit]');
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      const cur = form.elements.current_password.value;
      const next = form.elements.new_password.value;
      const confirm = form.elements.confirm_password.value;
      if (!cur) { form.elements.current_password.focus(); toastError('Bitte aktuelles Passwort eingeben.'); return; }
      if (next.length < 8 || next.length > 128) { form.elements.new_password.focus(); toastError('Neues Passwort muss 8–128 Zeichen lang sein.'); return; }
      if (next !== confirm) { form.elements.confirm_password.focus(); toastError('Passwörter stimmen nicht überein.'); return; }
      setBusy(submitBtn, true);
      try {
        await api('/auth/password', { method: 'POST', body: { current_password: cur, new_password: next } });
        form.reset();
        toastSuccess('Passwort wurde geändert.');
      } catch (err) {
        if (err?.status === 403) toastError('Aktuelles Passwort ist falsch.');
        else if (err?.status === 409) toastError('Authentifizierung ist deaktiviert.');
        else toastError(err?.message || 'Passwort konnte nicht geändert werden.');
      } finally {
        setBusy(submitBtn, false);
      }
    });
  }

  // ---------- Admin sections ----------
  function settingsCardHtml() {
    return `
      <section class="card" data-settings-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('sliders')}<span>Allgemeine Einstellungen</span></h2>
            <div class="card-subtitle">Servername, Medienspeicher und Zeitlimits für Hintergrundjobs.</div>
          </div>
        </div>
        <div class="card-body">
          <form class="stack-4" data-settings-form novalidate>
            <div>
              <div class="form-section-title" style="margin-bottom:8px">Allgemein</div>
              <div class="form-grid-3">
                <div class="field">
                  <label class="field-label" for="set-server-name">Server-Name</label>
                  <input class="input" id="set-server-name" name="general.server_name" type="text" maxlength="100" required>
                </div>
                <div class="field">
                  <label class="field-label" for="set-language">Sprache</label>
                  <input class="input" id="set-language" name="general.language" type="text" maxlength="16" pattern="[a-z\\x2d]{2,16}" required placeholder="de">
                </div>
                <div class="field">
                  <label class="field-label" for="set-timezone">Zeitzone</label>
                  <input class="input" id="set-timezone" name="general.timezone" type="text" maxlength="64" required placeholder="Europe/Berlin">
                </div>
              </div>
            </div>
            <div>
              <div class="form-section-title" style="margin-bottom:8px">Speicher</div>
              <div class="form-grid-3">
                <div class="field" style="grid-column:1/-1">
                  <label class="field-label" for="set-media-root">Medien-Stammverzeichnis</label>
                  <input class="input mono" id="set-media-root" name="storage.media_root" type="text" maxlength="4096" required placeholder="~/.local/share/camera-hub/data/media">
                  <div class="field-hint">Layout: &lt;media_root&gt;/&lt;camera_id&gt;/&lt;kind&gt;/&lt;vorlage&gt;. Keine „..“-Segmente.</div>
                </div>
                <div class="field">
                  <label class="field-label" for="set-cleanup">Bereinigungsintervall (Std.)</label>
                  <input class="input" id="set-cleanup" name="storage.cleanup_interval_hours" type="number" min="1" max="168" step="1" required>
                </div>
                <div class="field">
                  <label class="field-label" for="set-disk-warning">Speicherwarnung (%)</label>
                  <input class="input" id="set-disk-warning" name="storage.disk_warning_percent" type="number" min="1" max="100" step="1" required>
                </div>
              </div>
            </div>
            <div>
              <div class="form-section-title" style="margin-bottom:8px">System &amp; Jobs</div>
              <div class="form-grid-3">
                <div class="field">
                  <label class="field-label" for="set-zip-timeout">ZIP-Timeout (Sek.)</label>
                  <input class="input" id="set-zip-timeout" name="system.zip_timeout_seconds" type="number" min="1" max="3600" step="1" required>
                </div>
                <div class="field">
                  <label class="field-label" for="set-timelapse-timeout">Timelapse-Timeout (Sek.)</label>
                  <input class="input" id="set-timelapse-timeout" name="system.timelapse_timeout_seconds" type="number" min="1" max="3600" step="1" required>
                </div>
                <div class="field" style="justify-content:flex-end">
                  <label class="switch" for="set-reboot">
                    <input type="checkbox" id="set-reboot" name="system.enable_reboot">
                    <span class="switch-track" aria-hidden="true"></span>
                    <span class="switch-label">Neustart erlauben</span>
                  </label>
                </div>
              </div>
            </div>
            <div class="flex wrap">
              <button type="submit" class="btn btn-primary" data-settings-submit>${icon('save')}<span>Einstellungen speichern</span></button>
            </div>
          </form>
        </div>
      </section>`;
  }

  function bindSettingsForm(root) {
    const form = root.querySelector('[data-settings-form]');
    if (!form) return;
    const submitBtn = form.querySelector('[data-settings-submit]');
    const fill = (s) => {
      if (!s) return;
      form.elements['general.server_name'].value = s.general?.server_name || '';
      form.elements['general.language'].value = s.general?.language || 'de';
      form.elements['general.timezone'].value = s.general?.timezone || '';
      form.elements['storage.media_root'].value = s.storage?.media_root || '';
      form.elements['storage.cleanup_interval_hours'].value = s.storage?.cleanup_interval_hours ?? 12;
      form.elements['storage.disk_warning_percent'].value = s.storage?.disk_warning_percent ?? 90;
      form.elements['system.zip_timeout_seconds'].value = s.system?.zip_timeout_seconds ?? 300;
      form.elements['system.timelapse_timeout_seconds'].value = s.system?.timelapse_timeout_seconds ?? 600;
      form.elements['system.enable_reboot'].checked = Boolean(s.system?.enable_reboot);
    };
    fill(settings);

    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      for (const input of form.querySelectorAll('input')) {
        if (!input.checkValidity()) {
          input.reportValidity();
          input.focus();
          return;
        }
      }
      const payload = {
        general: {
          server_name: form.elements['general.server_name'].value.trim(),
          language: form.elements['general.language'].value.trim(),
          timezone: form.elements['general.timezone'].value.trim(),
        },
        storage: {
          media_root: form.elements['storage.media_root'].value.trim(),
          cleanup_interval_hours: Number(form.elements['storage.cleanup_interval_hours'].value),
          disk_warning_percent: Number(form.elements['storage.disk_warning_percent'].value),
        },
        system: {
          enable_reboot: form.elements['system.enable_reboot'].checked,
          zip_timeout_seconds: Number(form.elements['system.zip_timeout_seconds'].value),
          timelapse_timeout_seconds: Number(form.elements['system.timelapse_timeout_seconds'].value),
        },
      };
      setBusy(submitBtn, true);
      try {
        const saved = await api('/settings', { method: 'PUT', body: payload });
        settings = saved || payload;
        fill(settings);
        toastSuccess('Einstellungen gespeichert.');
      } catch (err) {
        toastError(err?.message || 'Einstellungen konnten nicht gespeichert werden.');
      } finally {
        setBusy(submitBtn, false);
      }
    });
  }

  function logsCardHtml() {
    return `
      <section class="card" data-logs-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('fileText')}<span>Protokolle</span></h2>
            <div class="card-subtitle">Letzte Zeilen der Server-Logdateien (max. 2000 Zeilen).</div>
          </div>
        </div>
        <div class="card-body">
          <div class="log-controls">
            <div class="field">
              <label class="field-label" for="log-file-select">Logdatei</label>
              <select class="select" id="log-file-select" data-log-select><option value="">Lade Protokolle …</option></select>
            </div>
            <div class="field" style="flex:0 1 140px;min-width:120px">
              <label class="field-label" for="log-lines-select">Zeilen</label>
              <select class="select" id="log-lines-select" data-log-lines>
                ${[100, 200, 500, 1000, 2000].map((n) => `<option value="${n}" ${n === 200 ? 'selected' : ''}>${n}</option>`).join('')}
              </select>
            </div>
            <button type="button" class="btn" data-log-refresh>${icon('refresh')}<span>Aktualisieren</span></button>
          </div>
          <div class="flex-between text-xs muted" style="margin-bottom:8px">
            <span data-log-meta>Kein Protokoll ausgewählt</span>
            <button type="button" class="link-button" data-copy-root hidden>${''}</button>
          </div>
          <pre class="log-viewer" data-log-viewer tabindex="0" aria-label="Protokollinhalt">–</pre>
        </div>
      </section>`;
  }

  function bindLogs(root) {
    const select = root.querySelector('[data-log-select]');
    const linesSelect = root.querySelector('[data-log-lines]');
    const refreshBtn = root.querySelector('[data-log-refresh]');
    const viewer = root.querySelector('[data-log-viewer]');
    const meta = root.querySelector('[data-log-meta]');

    async function loadLogList() {
      try {
        const data = await api('/logs');
        logs = Array.isArray(data?.logs) ? data.logs : (Array.isArray(data) ? data : []);
        if (!logs.length) {
          select.innerHTML = '<option value="">Keine Protokolle vorhanden</option>';
          viewer.textContent = 'Es sind keine Logdateien vorhanden.';
          meta.textContent = '0 Protokolle';
          return;
        }
        select.innerHTML = logs.map((log) => `<option value="${esc(log.name)}">${esc(log.name)} (${esc(fmtBytes(log.size_bytes))})</option>`).join('');
        if (!logs.some((l) => l.name === currentLogName)) currentLogName = logs[0].name;
        select.value = currentLogName;
        await loadLogContent();
      } catch (err) {
        select.innerHTML = '<option value="">Protokolle nicht verfügbar</option>';
        viewer.textContent = err?.message || 'Protokolle konnten nicht geladen werden.';
      }
    }

    async function loadLogContent() {
      if (!currentLogName) return;
      const log = logs.find((l) => l.name === currentLogName);
      meta.textContent = log ? `${log.name} · ${fmtBytes(log.size_bytes)} · geändert ${fmtDateTime(log.modified_at)}` : currentLogName;
      viewer.textContent = 'Lade Protokoll …';
      try {
        const content = await api(`/logs/${encodeURIComponent(currentLogName)}`, { query: { lines: currentLines } });
        if (destroyed) return;
        const text = typeof content === 'string' ? content : (content?.lines ? content.lines.join('\n') : JSON.stringify(content));
        viewer.textContent = text && text.length ? text : '(Protokoll ist leer)';
        viewer.scrollTop = viewer.scrollHeight;
      } catch (err) {
        if (destroyed) return;
        viewer.textContent = `Protokoll konnte nicht geladen werden: ${err?.message || 'Unbekannter Fehler'}`;
      }
    }

    select.addEventListener('change', () => {
      currentLogName = select.value;
      loadLogContent();
    });
    linesSelect.addEventListener('change', () => {
      currentLines = Number(linesSelect.value) || 200;
      loadLogContent();
    });
    refreshBtn.addEventListener('click', async () => {
      setBusy(refreshBtn, true);
      try {
        await loadLogList();
      } finally {
        setBusy(refreshBtn, false);
      }
    });

    loadLogList();
  }

  function backupCardHtml() {
    return `
      <section class="card" data-backup-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('archive')}<span>Backup &amp; Wiederherstellung</span></h2>
            <div class="card-subtitle">Sicherung enthält Einstellungen und Kamerakonfiguration (inkl. Zugangsdaten) – vertraulich behandeln.</div>
          </div>
        </div>
        <div class="card-body stack-4">
          <div class="flex wrap">
            <button type="button" class="btn btn-primary" data-backup-download>${icon('download')}<span>Backup herunterladen (.tar.gz)</span></button>
            <span class="text-xs muted">Enthält Einstellungen und Kameras; keine Benutzer, Sitzungen oder API-Schlüssel.</span>
          </div>
          <hr class="form-divider">
          <form class="stack-3" data-restore-form novalidate>
            <div class="field">
              <label class="field-label" for="restore-file">Backup wiederherstellen (.tar.gz, max. 8 MiB)</label>
              <input class="input" id="restore-file" name="backup_file" type="file" accept=".tar.gz,.tgz,application/gzip,application/x-gzip">
              <div class="field-hint">Ersetzt Einstellungen und Kameras atomar. Benutzer, Passwörter, Sitzungen und API-Schlüssel bleiben erhalten.</div>
            </div>
            <div class="field-error" data-restore-error role="alert"></div>
            <div>
              <button type="submit" class="btn btn-danger" data-restore-submit>${icon('upload')}<span>Backup wiederherstellen</span></button>
            </div>
          </form>
        </div>
      </section>`;
  }

  function bindBackup(root) {
    const downloadBtn = root.querySelector('[data-backup-download]');
    const form = root.querySelector('[data-restore-form]');
    const errorEl = root.querySelector('[data-restore-error]');
    const submitBtn = root.querySelector('[data-restore-submit]');
    const fileInput = form.elements.backup_file;

    downloadBtn.addEventListener('click', async () => {
      setBusy(downloadBtn, true);
      try {
        const name = await downloadPost('/backup', { method: 'POST', fallbackName: 'camera-hub-backup.tar.gz', timeout: 300000 });
        toastSuccess(`Backup heruntergeladen (${name}).`);
      } catch (err) {
        toastError(err?.message || 'Backup konnte nicht erstellt werden.');
      } finally {
        setBusy(downloadBtn, false);
      }
    });

    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      errorEl.textContent = '';
      const file = fileInput.files?.[0];
      if (!file) {
        errorEl.textContent = 'Bitte eine Backup-Datei (.tar.gz) auswählen.';
        fileInput.focus();
        return;
      }
      if (file.size > MAX_RESTORE_BYTES) {
        errorEl.textContent = `Die Datei ist zu groß (${fmtBytes(file.size)}). Maximal erlaubt sind 8 MiB.`;
        return;
      }
      const ok = await confirmDialog({
        title: 'Backup wiederherstellen?',
        message: 'Alle aktuellen Einstellungen und Kamerakonfigurationen werden durch den Inhalt des Backups ersetzt. Dieser Vorgang kann nicht rückgängig gemacht werden.',
        confirmText: 'Wiederherstellen',
        danger: true,
        requireCheckbox: 'Mir ist bewusst, dass Einstellungen und Kameras überschrieben werden.',
      });
      if (!ok) return;
      setBusy(submitBtn, true);
      try {
        await api('/backup/restore', {
          method: 'POST',
          body: file,
          headers: { 'Content-Type': 'application/gzip' },
          timeout: 300000,
        });
        toastSuccess('Backup wurde erfolgreich wiederhergestellt.');
        form.reset();
        window.dispatchEvent(new CustomEvent('camera-hub:session-changed'));
      } catch (err) {
        errorEl.textContent = err?.message || 'Wiederherstellung fehlgeschlagen.';
        toastError(errorEl.textContent);
      } finally {
        setBusy(submitBtn, false);
      }
    });
  }

  function authCardHtml() {
    return `
      <section class="card" id="auth" data-auth-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('shield')}<span>Authentifizierung &amp; Konten</span></h2>
            <div class="card-subtitle">Anmeldung, Gastzugang und Administrator-Schutz.</div>
          </div>
        </div>
        <div class="card-body">
          <form class="stack-4" data-auth-form novalidate>
            <div class="alert alert-info">
              ${icon('info')}
              <div class="grow">Der Administrator-Account${me.user?.username ? ` <strong>${esc(me.user.username)}</strong>` : ''} wird über die Ersteinrichtung festgelegt und kann hier nicht entfernt oder umbenannt werden – es bleibt immer mindestens ein Administrator bestehen (Schutz vor Aussperrung). Das eigene Passwort änderst du unten im Bereich „Eigenes Passwort ändern“.</div>
            </div>

            <div class="field">
              <label class="switch" for="auth-enabled">
                <input type="checkbox" id="auth-enabled" name="auth_enabled">
                <span class="switch-track" aria-hidden="true"></span>
                <span class="switch-label">Authentifizierung aktiviert</span>
              </label>
              <div class="field-hint">Ist die Authentifizierung ausgeschaltet, hat jeder im Netzwerk vollen Administratorzugriff (nur für vertrauenswürdige Netze!).</div>
            </div>

            <div class="field" data-auth-current-password-field hidden>
              <label class="field-label" for="auth-current-password">Aktuelles Admin-Passwort</label>
              <input class="input" id="auth-current-password" name="current_password" type="password" autocomplete="current-password" maxlength="128">
              <div class="field-hint">Erforderlich, um die Authentifizierung zu deaktivieren.</div>
            </div>

            <div class="field" data-auth-off-warning hidden>
              <div class="alert alert-warning">${icon('alertTriangle')}<div class="grow"><strong>Achtung:</strong> Ohne Authentifizierung sind Kameras, Aufnahmen, Einstellungen und API-Schlüssel für alle im Netzwerk ohne Anmeldung erreichbar.</div></div>
            </div>

            <hr class="form-divider">
            <div class="form-section-title">Gastzugang (nur Lesen)</div>
            <div class="field">
              <label class="switch" for="guest-enabled">
                <input type="checkbox" id="guest-enabled" name="guest_enabled">
                <span class="switch-track" aria-hidden="true"></span>
                <span class="switch-label">Gastzugang aktiviert</span>
              </label>
              <div class="field-hint">Gäste sehen Live-Ansicht, nicht-admin-Kameras, Medien, Ereignisse und Systemwerte, können aber nichts ändern.</div>
            </div>
            <div class="form-grid">
              <div class="field">
                <label class="field-label" for="guest-username">Gast-Benutzername</label>
                <input class="input" id="guest-username" name="guest_username" type="text" maxlength="64" pattern="[A-Za-z0-9._\\x2d]{1,64}" autocomplete="off" placeholder="guest">
                <div class="field-hint">1–64 Zeichen: Buchstaben, Ziffern, Punkt, Unterstrich, Bindestrich.</div>
              </div>
              <div class="field">
                <label class="field-label" for="guest-password">Gast-Passwort</label>
                <input class="input" id="guest-password" name="guest_password" type="password" autocomplete="new-password" minlength="8" maxlength="128" placeholder="Neues Passwort (8–128 Zeichen)">
                <div class="field-hint" data-guest-password-hint>Optional – leer lassen, um ein bestehendes Passwort zu behalten.</div>
              </div>
            </div>

            <div class="flex wrap">
              <button type="submit" class="btn btn-primary" data-auth-submit>${icon('save')}<span>Authentifizierung speichern</span></button>
            </div>
          </form>
        </div>
      </section>`;
  }

  function bindAuth(root) {
    const form = root.querySelector('[data-auth-form]');
    const submitBtn = root.querySelector('[data-auth-submit]');
    const authToggle = form.elements.auth_enabled;
    const guestToggle = form.elements.guest_enabled;
    const guestUser = form.elements.guest_username;
    const guestPass = form.elements.guest_password;
    const currentPassword = form.elements.current_password;
    const currentPasswordField = root.querySelector('[data-auth-current-password-field]');
    const offWarning = root.querySelector('[data-auth-off-warning]');
    const guestHint = root.querySelector('[data-guest-password-hint]');

    const fill = (s) => {
      if (!s) return;
      authSettings = s;
      authToggle.checked = s.auth_enabled !== false;
      guestToggle.checked = Boolean(s.guest_enabled);
      guestUser.value = s.guest_username || 'guest';
      guestPass.value = '';
      guestPass.placeholder = s.guest_password_set
        ? '•••••••• (gesetzt – leer lassen zum Behalten)'
        : 'Neues Passwort (8–128 Zeichen)';
      guestHint.textContent = s.guest_password_set
        ? 'Gast-Passwort ist gesetzt – leer lassen zum Behalten.'
        : 'Optional beim Aktivieren des Gastzugangs setzen (8–128 Zeichen).';
      currentPassword.value = '';
      currentPasswordField.hidden = true;
      offWarning.hidden = authToggle.checked;
    };
    fill(authSettings);

    const syncDisableFields = () => {
      const disabling = Boolean(authSettings?.auth_enabled !== false && !authToggle.checked);
      offWarning.hidden = authToggle.checked;
      currentPasswordField.hidden = !disabling;
      if (!disabling) currentPassword.value = '';
    };
    authToggle.addEventListener('change', syncDisableFields);

    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      const wasEnabled = authSettings?.auth_enabled !== false;
      const wantEnabled = authToggle.checked;
      const guestEnabled = guestToggle.checked;
      const guestUsername = guestUser.value.trim();
      const guestPassword = guestPass.value;
      if (!/^[A-Za-z0-9._-]{1,64}$/.test(guestUsername)) {
        guestUser.focus();
        toastError('Gast-Benutzername: 1–64 Zeichen, nur Buchstaben, Ziffern, Punkt, Unterstrich und Bindestrich.');
        return;
      }
      if (guestPassword && (guestPassword.length < 8 || guestPassword.length > 128)) {
        guestPass.focus();
        toastError('Gast-Passwort muss 8–128 Zeichen lang sein.');
        return;
      }
      if (wasEnabled && !wantEnabled) {
        if (!currentPassword.value) {
          currentPasswordField.hidden = false;
          currentPassword.focus();
          toastError('Bitte aktuelles Admin-Passwort eingeben, um die Authentifizierung zu deaktivieren.');
          return;
        }
        const confirmed = await confirmDialog({
          title: 'Authentifizierung wirklich deaktivieren?',
          message: 'Danach ist Eule ohne Anmeldung für jeden im Netzwerk zugänglich – mit vollen Administratorrechten auf Kameras, Aufnahmen, Einstellungen und API-Schlüssel.',
          html: `<div class="alert alert-danger">${icon('shieldOff')}<div class="grow">Diese Option ist nur für streng abgeschirmte, vertrauenswürdige Netze gedacht. Die Einstellung kann jederzeit wieder aktiviert werden.</div></div>`,
          confirmText: 'Authentifizierung deaktivieren',
          cancelText: 'Abbrechen',
          danger: true,
          requireCheckbox: 'Mir ist bewusst, dass jeder im Netzwerk vollen Zugriff erhält.',
        });
        if (!confirmed) {
          authToggle.checked = true;
          syncDisableFields();
          return;
        }
      }
      const payload = {
        auth_enabled: wantEnabled,
        guest_enabled: guestEnabled,
        guest_username: guestUsername,
      };
      if (guestPassword) payload.guest_password = guestPassword;
      if (wasEnabled && !wantEnabled) payload.current_password = currentPassword.value;
      setBusy(submitBtn, true);
      try {
        const saved = await api('/auth/settings', { method: 'PUT', body: payload });
        toastSuccess(wantEnabled ? 'Sicherheitseinstellungen gespeichert.' : 'Authentifizierung wurde deaktiviert.');
        if (wasEnabled !== wantEnabled) {
          await refreshMe().catch(() => {});
          window.dispatchEvent(new CustomEvent('camera-hub:session-changed'));
          return;
        }
        authSettings = saved || { ...authSettings, ...payload, guest_password_set: authSettings?.guest_password_set || Boolean(guestPassword) };
        fill(authSettings);
      } catch (err) {
        toastError(err?.message || 'Authentifizierungseinstellungen konnten nicht gespeichert werden.');
      } finally {
        setBusy(submitBtn, false);
      }
    });
  }

  // Build admin-only cards
  if (isAdmin) {
    adminSections.innerHTML = `
      ${settingsCardHtml()}
      ${logsCardHtml()}
      ${backupCardHtml()}
      <section class="card" data-apikeys-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('key')}<span>API-Schlüssel</span></h2>
            <div class="card-subtitle">Für Skripte und Integrationen (Header <span class="mono">Authorization: Bearer ch_…</span>). Schlüssel werden nur einmal angezeigt.</div>
          </div>
        </div>
        <div class="card-body" data-apikeys-slot></div>
      </section>
      ${authCardHtml()}
      ${passwordCardHtml()}
      <section class="card span-2" data-manifest-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('layers')}<span>Manifest &amp; Funktionsumfang</span></h2>
            <div class="card-subtitle">PWA-Manifest der Web-App und Übersicht der v1-Funktionen.</div>
          </div>
        </div>
        <div class="card-body" data-manifest-body><div class="skeleton skeleton-line" style="width:60%"></div></div>
      </section>`;

    bindSettingsForm(adminSections);
    bindLogs(adminSections);
    bindBackup(adminSections);
    bindAuth(adminSections);
    bindPasswordForm(adminSections);
    apiKeysPanel = createApiKeysPanel();
    adminSections.querySelector('[data-apikeys-slot]')?.appendChild(apiKeysPanel.node);

    // Load admin data in parallel (settings needed for disk warning too).
    api('/settings', { signal }).then((s) => {
      if (destroyed) return;
      settings = s;
      const form = adminSections.querySelector('[data-settings-form]');
      if (form && s) {
        form.elements['general.server_name'].value = s.general?.server_name || '';
        form.elements['general.language'].value = s.general?.language || 'de';
        form.elements['general.timezone'].value = s.general?.timezone || '';
        form.elements['storage.media_root'].value = s.storage?.media_root || '';
        form.elements['storage.cleanup_interval_hours'].value = s.storage?.cleanup_interval_hours ?? 12;
        form.elements['storage.disk_warning_percent'].value = s.storage?.disk_warning_percent ?? 90;
        form.elements['system.zip_timeout_seconds'].value = s.system?.zip_timeout_seconds ?? 300;
        form.elements['system.timelapse_timeout_seconds'].value = s.system?.timelapse_timeout_seconds ?? 600;
        form.elements['system.enable_reboot'].checked = Boolean(s.system?.enable_reboot);
      }
    }).catch((err) => {
      if (destroyed || err?.name === 'AbortError') return;
      if (err?.status !== 401) toastError(err?.message || 'Einstellungen konnten nicht geladen werden.');
    });

    api('/auth/settings', { signal }).then((s) => {
      if (destroyed || !s) return;
      const form = adminSections.querySelector('[data-auth-form]');
      if (!form) return;
      authSettings = s;
      const authToggle = form.elements.auth_enabled;
      const guestToggle = form.elements.guest_enabled;
      const guestUser = form.elements.guest_username;
      const guestPass = form.elements.guest_password;
      authToggle.checked = s.auth_enabled !== false;
      guestToggle.checked = Boolean(s.guest_enabled);
      guestUser.value = s.guest_username || 'guest';
      guestPass.placeholder = s.guest_password_set ? '•••••••• (gesetzt – leer lassen zum Behalten)' : 'Neues Passwort (8–128 Zeichen)';
      const hint = adminSections.querySelector('[data-guest-password-hint]');
      if (hint) hint.textContent = s.guest_password_set ? 'Gast-Passwort ist gesetzt – leer lassen zum Behalten.' : 'Optional beim Aktivieren des Gastzugangs setzen (8–128 Zeichen).';
    }).catch((err) => {
      if (destroyed || err?.name === 'AbortError') return;
      if (err?.status !== 401) toastError(err?.message || 'Authentifizierungseinstellungen konnten nicht geladen werden.');
    });
  } else {
    adminSections.innerHTML = `
      ${passwordCardHtml()}
      <section class="card span-2" data-readonly-note>
        <div class="card-body">
          <div class="alert alert-info">${icon('lock')}<div class="grow"><strong>Nur-Lese-Zugriff (Gast):</strong> Protokolle, Backup/Wiederherstellung, Einstellungen, API-Schlüssel und Authentifizierungseinstellungen sind Administratoren vorbehalten.</div></div>
        </div>
      </section>
      <section class="card span-2" data-manifest-card>
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('layers')}<span>Manifest &amp; Funktionsumfang</span></h2>
            <div class="card-subtitle">PWA-Manifest der Web-App und Übersicht der v1-Funktionen.</div>
          </div>
        </div>
        <div class="card-body" data-manifest-body><div class="skeleton skeleton-line" style="width:60%"></div></div>
      </section>`;
    bindPasswordForm(adminSections);
  }

  refreshStatsBtn.addEventListener('click', async () => {
    setBusy(refreshStatsBtn, true);
    await Promise.all([loadStats(), loadInfo(), loadHealth()]);
    setBusy(refreshStatsBtn, false);
  });

  await Promise.all([loadStats(), loadInfo(), loadHealth(), loadManifest()]);

  statsTimer = setInterval(() => {
    if (!document.hidden) loadStats();
  }, 2000);
  const onVisibility = () => { if (!document.hidden) loadStats(); };
  document.addEventListener('visibilitychange', onVisibility);

  if (ctx.hash === '#auth') {
    requestAnimationFrame(() => node.querySelector('#auth')?.scrollIntoView({ behavior: 'smooth', block: 'start' }));
  }

  return {
    node,
    title: 'System',
    context: { section: 'System', detail: settings?.general?.server_name || '' },
    cleanup() {
      destroyed = true;
      clearInterval(statsTimer);
      document.removeEventListener('visibilitychange', onVisibility);
    },
  };
}
