// Automations page (/automations): summary cards, per-camera automation links,
// recent event timeline with camera/type/date filters and auto-refresh.
import { el, esc, emptyStateHtml, setBusy } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';
import { fmtDateTime, fmtRelative, fmtDuration, localDateStr } from '../format.js';
import { toastError } from '../toast.js';

const EVENT_LABELS = {
  motion: 'Bewegung erkannt',
  snapshot: 'Schnappschuss aufgenommen',
  movie: 'Video aufgenommen',
  action: 'Aktion ausgeführt',
};

const EVENT_ICONS = {
  motion: 'activity',
  snapshot: 'camera',
  movie: 'film',
  action: 'zap',
};

function enabledNotifications(cam) {
  const n = cam?.notifications || {};
  const list = [];
  if (n.webhook?.enabled) list.push('Webhook');
  if (n.shell?.enabled) list.push('Shell');
  if (n.email?.enabled) list.push('E-Mail');
  if (n.telegram?.enabled) list.push('Telegram');
  return list;
}

function scheduleLabel(cam) {
  const s = cam?.schedule;
  if (!s?.enabled) return 'Inaktiv';
  return s.mode === 'outside' ? 'Außerhalb der Zeiten' : 'Während der Zeiten';
}

function summaryHtml(cameras) {
  const schedules = cameras.filter((c) => c.schedule?.enabled).length;
  const withNotifications = cameras.filter((c) => enabledNotifications(c).length > 0);
  const actions = cameras.reduce((sum, c) => sum + (c.actions?.buttons?.length || 0), 0);
  const motion = cameras.filter((c) => c.motion?.enabled && c.enabled).length;
  return `
    <div class="summary-grid">
      <div class="stat-card">
        <div class="stat-card-top"><span class="stat-card-label">Aktive Zeitpläne</span><span class="stat-card-icon">${icon('calendar')}</span></div>
        <div class="stat-card-value">${schedules}</div>
        <div class="stat-card-sub">von ${cameras.length} Kamera${cameras.length === 1 ? '' : 's'} mit aktivem Zeitplan</div>
      </div>
      <div class="stat-card">
        <div class="stat-card-top"><span class="stat-card-label">Benachrichtigungen</span><span class="stat-card-icon motion">${icon('bell')}</span></div>
        <div class="stat-card-value">${withNotifications.length}</div>
        <div class="stat-card-sub">${withNotifications.length ? `Kameras mit aktivem Dienst: ${withNotifications.map((c) => esc(c.name || `Kamera ${c.id}`)).slice(0, 3).join(', ')}${withNotifications.length > 3 ? ' …' : ''}` : 'Keine Dienste aktiviert'}</div>
      </div>
      <div class="stat-card">
        <div class="stat-card-top"><span class="stat-card-label">Eigene Aktionen</span><span class="stat-card-icon success">${icon('zap')}</span></div>
        <div class="stat-card-value">${actions}</div>
        <div class="stat-card-sub">Buttons für die Live-Ansicht konfiguriert</div>
      </div>
      <div class="stat-card">
        <div class="stat-card-top"><span class="stat-card-label">Bewegungserkennung</span><span class="stat-card-icon neutral">${icon('activity')}</span></div>
        <div class="stat-card-value">${motion}</div>
        <div class="stat-card-sub">aktive Kameras mit Erkennung</div>
      </div>
    </div>`;
}

function cameraOverviewHtml(cameras, isAdmin) {
  if (!cameras.length) return '';
  return `
    <section class="card" style="margin-bottom:24px">
      <div class="card-header">
        <div>
          <h2 class="card-title">${icon('sliders')}<span>Automationen je Kamera</span></h2>
          <div class="card-subtitle">Zeitplan, Benachrichtigungen und Aktionen direkt je Kamera öffnen.</div>
        </div>
      </div>
      <div class="card-body">
        <div class="automation-cameras">
          ${cameras.map((cam) => {
            const notes = enabledNotifications(cam);
            const actionCount = cam.actions?.buttons?.length || 0;
            return `
              <div class="automation-camera">
                <div class="flex-between" style="gap:8px">
                  <div class="flex" style="gap:8px;min-width:0">
                    <span class="status-dot ${cam.enabled ? (cam.state?.online === false ? 'offline' : 'online') : 'paused'}"></span>
                    <strong class="truncate">${esc(cam.name || `Kamera ${cam.id}`)}</strong>
                  </div>
                  <a class="text-xs" href="/live/${encodeURIComponent(cam.id)}">Live</a>
                </div>
                <div class="flex wrap" style="gap:6px">
                  <span class="chip ${cam.schedule?.enabled ? '' : 'muted'}">${icon('calendar')}${esc(scheduleLabel(cam))}</span>
                  <span class="chip">${icon('bell')}${notes.length ? esc(notes.join(', ')) : 'Keine Benachrichtigungen'}</span>
                  <span class="chip">${icon('zap')}${actionCount} Aktion${actionCount === 1 ? '' : 'en'}</span>
                </div>
                <div class="automation-camera-links">
                  ${isAdmin ? `<a class="btn btn-sm" href="/cameras/${encodeURIComponent(cam.id)}/schedule">${icon('calendar')}<span>Zeitplan</span></a>
                  <a class="btn btn-sm" href="/cameras/${encodeURIComponent(cam.id)}/notifications">${icon('bell')}<span>Benachrichtigungen</span></a>
                  <a class="btn btn-sm btn-ghost" href="/cameras/${encodeURIComponent(cam.id)}/actions">${icon('zap')}<span>Aktionen</span></a>` : '<span class="text-xs muted">Nur-Lese-Zugriff</span>'}
                </div>
              </div>`;
          }).join('')}
        </div>
      </div>
    </section>`;
}

function eventItemHtml(ev, camera, isAdmin) {
  const label = EVENT_LABELS[ev.type] || ev.type || 'Ereignis';
  const iconName = EVENT_ICONS[ev.type] || 'circleDot';
  const iconCls = ev.type === 'motion' ? '' : ev.type === 'snapshot' ? 'type-start' : ev.type === 'movie' ? 'type-end' : 'type-start';
  let duration = '';
  if (ev.started_at && ev.ended_at) {
    const secs = Math.round((new Date(ev.ended_at).getTime() - new Date(ev.started_at).getTime()) / 1000);
    if (Number.isFinite(secs) && secs >= 0) duration = fmtDuration(secs);
  }
  const camName = camera?.name || `Kamera ${ev.camera_id}`;
  const mediaLinks = [];
  if (ev.picture_path) {
    mediaLinks.push(`<a class="btn btn-sm" href="/api/v1/media/file?path=${encodeURIComponent(ev.picture_path)}" target="_blank" rel="noopener">${icon('image')}<span>Bild öffnen</span></a>`);
    mediaLinks.push(`<a class="btn btn-sm btn-ghost" href="/media?camera=${encodeURIComponent(ev.camera_id)}&kind=pictures&path=${encodeURIComponent(ev.picture_path)}">${icon('folderOpen')}<span>Im Archiv</span></a>`);
  }
  if (ev.movie_path) {
    mediaLinks.push(`<a class="btn btn-sm" href="/api/v1/media/file?path=${encodeURIComponent(ev.movie_path)}" target="_blank" rel="noopener">${icon('film')}<span>Video öffnen</span></a>`);
    mediaLinks.push(`<a class="btn btn-sm btn-ghost" href="/media?camera=${encodeURIComponent(ev.camera_id)}&kind=movies&path=${encodeURIComponent(ev.movie_path)}">${icon('folderOpen')}<span>Im Archiv</span></a>`);
  }
  const typeLabel = ev.type === 'motion' ? 'Bewegung' : ev.type === 'snapshot' ? 'Schnappschuss' : ev.type === 'movie' ? 'Video' : ev.type === 'action' ? 'Aktion' : (ev.type || 'Ereignis');
  return `
    <article class="event-item" data-event-id="${esc(ev.id)}">
      <div class="event-icon ${iconCls}" aria-hidden="true">${icon(iconName)}</div>
      <div class="grow" style="min-width:0">
        <div class="event-title">
          <span>${esc(label)}</span>
          <span class="badge badge-accent" style="font-weight:600">${esc(typeLabel)}</span>
          <a class="text-xs" href="/live/${encodeURIComponent(ev.camera_id)}">${esc(camName)}</a>
        </div>
        <div class="event-meta">
          <span>${esc(fmtDateTime(ev.started_at))}</span>
          <span>·</span>
          <span>${esc(fmtRelative(ev.started_at))}</span>
          ${ev.ended_at ? `<span>·</span><span>Ende ${esc(fmtDateTime(ev.ended_at))}${duration ? ` (${esc(duration)})` : ''}</span>` : '<span>·</span><span>läuft / ohne Ende</span>'}
        </div>
        ${ev.details ? `<div class="event-details">${esc(typeof ev.details === 'string' ? ev.details : JSON.stringify(ev.details))}</div>` : ''}
      </div>
      <div class="event-actions">
        ${mediaLinks.join('')}
        <a class="btn btn-sm btn-ghost" href="/live/${encodeURIComponent(ev.camera_id)}" title="Kamera-Live-Ansicht öffnen">${icon('video')}<span>Kamera</span></a>
      </div>
    </article>`;
}

export async function render(ctx) {
  const isAdmin = ctx.isAdmin;
  const signal = ctx.signal;
  const node = el(`
    <div>
      <div class="page-header">
        <div class="page-heading">
          <h1 class="page-title">Automationen</h1>
          <p class="page-subtitle">Bewegungsereignisse, Zeitpläne, Benachrichtigungen und Aktionen im Überblick.</p>
        </div>
        <div class="page-actions">
          <span class="text-xs muted" data-auto-status aria-live="polite">Lade Ereignisse …</span>
          <button type="button" class="btn" data-action="refresh">${icon('refresh')}<span>Aktualisieren</span></button>
        </div>
      </div>
      <div data-summary></div>
      <div data-camera-overview></div>
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">${icon('activity')}<span>Letzte Ereignisse</span></h2>
            <div class="card-subtitle">Neueste Ereignisse zuerst – automatisch alle 10 Sekunden aktualisiert.</div>
          </div>
        </div>
        <div class="card-body">
          <div class="filters-bar" role="search" aria-label="Ereignisse filtern">
            <div class="field">
              <label class="field-label" for="ev-filter-camera">Kamera</label>
              <select class="select" id="ev-filter-camera" data-ev-camera>
                <option value="">Alle Kameras</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label" for="ev-filter-type">Ereignistyp</label>
              <select class="select" id="ev-filter-type" data-ev-type>
                <option value="">Alle Typen</option>
                <option value="motion">Bewegung</option>
                <option value="snapshot">Schnappschuss</option>
                <option value="movie">Video</option>
                <option value="action">Aktion</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label" for="ev-filter-date">Datum</label>
              <input class="input" type="date" id="ev-filter-date" data-ev-date>
            </div>
            <button type="button" class="btn btn-ghost btn-sm" data-ev-clear>${icon('x')}<span>Filter zurücksetzen</span></button>
          </div>
          <div data-events>
            <div class="skeleton skeleton-line" style="width:55%;height:16px"></div>
            <div class="skeleton skeleton-card" style="height:96px;margin-top:12px"></div>
            <div class="skeleton skeleton-card" style="height:96px;margin-top:10px"></div>
          </div>
        </div>
      </section>
    </div>`);

  const summaryEl = node.querySelector('[data-summary]');
  const overviewEl = node.querySelector('[data-camera-overview]');
  const eventsEl = node.querySelector('[data-events]');
  const autoStatusEl = node.querySelector('[data-auto-status]');
  const refreshBtn = node.querySelector('[data-action="refresh"]');
  const cameraFilter = node.querySelector('[data-ev-camera]');
  const typeFilter = node.querySelector('[data-ev-type]');
  const dateFilter = node.querySelector('[data-ev-date]');

  let cameras = [];
  let events = [];
  let errorMessage = null;
  let destroyed = false;
  let refreshing = false;
  let lastUpdated = null;

  function filteredEvents() {
    const camVal = cameraFilter.value;
    const typeVal = typeFilter.value;
    const dateVal = dateFilter.value;
    return events.filter((ev) => {
      if (camVal && String(ev.camera_id) !== String(camVal)) return false;
      if (typeVal && ev.type !== typeVal) return false;
      if (dateVal && localDateStr(ev.started_at) !== dateVal) return false;
      return true;
    });
  }

  function renderSummary() {
    summaryEl.innerHTML = summaryHtml(cameras);
    overviewEl.innerHTML = cameraOverviewHtml(cameras, isAdmin);
  }

  function renderEvents() {
    if (errorMessage && !events.length) {
      eventsEl.innerHTML = `
        <div class="error-state" role="alert">
          <div class="empty-icon">${icon('alertTriangle')}</div>
          <div class="empty-title">Ereignisse konnten nicht geladen werden</div>
          <div class="empty-text">${esc(errorMessage)}</div>
          <button type="button" class="btn" data-action="retry">${icon('refresh')}<span>Erneut versuchen</span></button>
        </div>`;
      return;
    }
    const list = filteredEvents();
    if (!list.length) {
      const filtersActive = Boolean(cameraFilter.value || typeFilter.value || dateFilter.value);
      eventsEl.innerHTML = emptyStateHtml({
        iconName: filtersActive ? 'search' : 'activity',
        title: filtersActive ? 'Keine Ereignisse für diese Filter' : 'Noch keine Ereignisse aufgezeichnet',
        text: filtersActive
          ? 'Passe Kamera, Typ oder Datum an, um weitere Ereignisse zu sehen.'
          : 'Sobald Bewegung erkannt oder eine Aktion ausgeführt wird, erscheint sie hier.',
      });
      return;
    }
    eventsEl.innerHTML = `<div class="event-list">${list.map((ev) => {
      const camera = cameras.find((c) => String(c.id) === String(ev.camera_id));
      return eventItemHtml(ev, camera, isAdmin);
    }).join('')}</div>`;
  }

  function ensureCameraOptions() {
    const current = cameraFilter.value;
    cameraFilter.innerHTML = '<option value="">Alle Kameras</option>'
      + cameras.map((cam) => `<option value="${esc(cam.id)}">${esc(cam.name || `Kamera ${cam.id}`)}</option>`).join('');
    if (current && cameras.some((c) => String(c.id) === String(current))) cameraFilter.value = current;
  }

  async function refresh({ silent = false } = {}) {
    if (destroyed || refreshing) return;
    refreshing = true;
    try {
      const camResp = await api('/cameras', { signal });
      if (destroyed) return;
      cameras = Array.isArray(camResp) ? camResp : (camResp?.cameras || []);
      ensureCameraOptions();
      renderSummary();

      const results = await Promise.all(cameras.map(async (cam) => {
        try {
          const data = await api(`/cameras/${encodeURIComponent(cam.id)}/events`, { query: { limit: 50 }, signal });
          return Array.isArray(data?.events) ? data.events : [];
        } catch (err) {
          if (err?.name === 'AbortError') return [];
          throw err;
        }
      }));
      if (destroyed) return;
      const merged = results.flat();
      merged.sort((a, b) => {
        const ta = new Date(a.started_at || 0).getTime();
        const tb = new Date(b.started_at || 0).getTime();
        if (tb !== ta) return tb - ta;
        return Number(b.id || 0) - Number(a.id || 0);
      });
      events = merged;
      errorMessage = null;
      lastUpdated = new Date();
      autoStatusEl.textContent = `Aktualisiert ${fmtRelative(lastUpdated)} · ${events.length} Ereignis${events.length === 1 ? '' : 'se'}`;
      renderEvents();
    } catch (err) {
      if (destroyed || err?.name === 'AbortError') return;
      errorMessage = err?.message || 'Ereignisse konnten nicht geladen werden.';
      autoStatusEl.textContent = 'Aktualisierung fehlgeschlagen';
      if (!silent) renderEvents();
      else if (!events.length) renderEvents();
    } finally {
      refreshing = false;
    }
  }

  cameraFilter.addEventListener('change', renderEvents);
  typeFilter.addEventListener('change', renderEvents);
  dateFilter.addEventListener('change', renderEvents);
  node.querySelector('[data-ev-clear]').addEventListener('click', () => {
    cameraFilter.value = '';
    typeFilter.value = '';
    dateFilter.value = '';
    renderEvents();
  });

  node.addEventListener('click', (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    if (target.closest('[data-action="refresh"]')) {
      setBusy(refreshBtn, true);
      refresh().finally(() => setBusy(refreshBtn, false));
    } else if (target.closest('[data-action="retry"]')) {
      refresh({ silent: false });
    }
  });

  await refresh({ silent: false });

  const timer = setInterval(() => {
    if (!document.hidden) refresh({ silent: true });
  }, 10000);
  const onVisibility = () => { if (!document.hidden) refresh({ silent: true }); };
  document.addEventListener('visibilitychange', onVisibility);

  return {
    node,
    title: 'Automationen',
    context: { section: 'Automationen', detail: `${cameras.length} Kamera${cameras.length === 1 ? '' : 's'}` },
    cleanup() {
      destroyed = true;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVisibility);
    },
  };
}
