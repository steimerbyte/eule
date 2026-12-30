// Media page (/media): camera/kind selector, filters, grouped thumbnail grid,
// cursor pagination, multi-select/bulk delete, ZIP downloads, viewer & timelapse builder.
import { el, esc, emptyStateHtml, setBusy } from '../dom.js';
import { icon } from '../icons.js';
import { api, triggerDownload } from '../api.js';
import { store } from '../store.js';
import { confirmDialog, openDialog } from '../dialog.js';
import { toastSuccess, toastError, toastInfo } from '../toast.js';
import { fmtBytes, fmtTime, fmtDuration, fmtDateHeading, dateFromItem } from '../format.js';
import { openMediaViewer, mediaDownloadUrl } from '../islands/media-viewer.js';
import { createTimelapseBuilder } from '../islands/timelapse-builder.js';

const PAGE_LIMIT = 60;

function kindLabel(kind) {
  return kind === 'movies' ? 'Videos' : 'Bilder';
}

function zipUrl(cameraId, kind, date = '') {
  const params = new URLSearchParams({ kind });
  if (date) params.set('date', date);
  return `/api/v1/cameras/${encodeURIComponent(cameraId)}/media/zip?${params.toString()}`;
}

export async function render(ctx) {
  const isAdmin = ctx.isAdmin;
  const signal = ctx.signal;
  const query = ctx.query || {};

  const camerasResp = await api('/cameras', { signal });
  if (signal?.aborted) return { node: el('<div></div>') };
  const cameras = Array.isArray(camerasResp) ? camerasResp : (camerasResp?.cameras || []);

  const headerHtml = `
    <div class="page-header">
      <div class="page-heading">
        <h1 class="page-title">Medien</h1>
        <p class="page-subtitle">Standbilder und Videos je Kamera durchsuchen, ansehen, herunterladen und aufräumen.</p>
      </div>
      <div class="page-actions">
        <button type="button" class="btn" data-action="timelapse" hidden>${icon('film')}<span>Timelapse erstellen</span></button>
        <button type="button" class="btn" data-action="refresh">${icon('refresh')}<span>Aktualisieren</span></button>
      </div>
    </div>`;

  if (!cameras.length) {
    const node = el(`
      <div>
        ${headerHtml}
        ${emptyStateHtml({
          iconName: 'image',
          title: 'Keine Kameras vorhanden',
          text: isAdmin
            ? 'Sobald eine Kamera eingerichtet ist, erscheinen hier ihre Standbilder und Videos.'
            : 'Es sind noch keine Kameras freigegeben.',
          actionHtml: isAdmin ? `<a class="btn btn-primary" href="/cameras">${icon('plus')}<span>Kameras einrichten</span></a>` : '',
        })}
      </div>`);
    return { node, title: 'Medien', context: { section: 'Medien', detail: '' } };
  }

  const queryCamera = query.camera && cameras.some((c) => String(c.id) === String(query.camera)) ? String(query.camera) : null;
  let cameraId = queryCamera || String(cameras[0].id);
  let kind = query.kind === 'movies' || query.kind === 'pictures' ? query.kind : store.rememberedMediaKind();
  let pendingPath = query.path || null;

  const node = el(`
    <div>
      ${headerHtml}
      <div class="card card-pad" style="margin-bottom:16px">
        <div class="media-toolbar" role="search" aria-label="Medien filtern">
          <div class="field">
            <label class="field-label" for="media-camera-select">Kamera</label>
            <select class="select" id="media-camera-select" data-media-camera>
              ${cameras.map((cam) => `<option value="${esc(cam.id)}">${esc(cam.name || `Kamera ${cam.id}`)}</option>`).join('')}
            </select>
          </div>
          <div class="field">
            <span class="field-label" id="media-kind-label">Typ</span>
            <div class="segmented" role="group" aria-labelledby="media-kind-label">
              <button type="button" data-media-kind="pictures" aria-pressed="${kind === 'pictures'}">${icon('image')}<span>Bilder</span></button>
              <button type="button" data-media-kind="movies" aria-pressed="${kind === 'movies'}">${icon('film')}<span>Videos</span></button>
            </div>
          </div>
          <div class="field">
            <label class="field-label" for="media-date-input">Datum</label>
            <input class="input" type="date" id="media-date-input" data-media-date>
          </div>
          <div class="field grow-field">
            <label class="field-label" for="media-search-input">Suche</label>
            <input class="input" type="search" id="media-search-input" data-media-search placeholder="Dateiname filtern …" autocomplete="off">
          </div>
          <div class="media-toolbar-actions">
            <button type="button" class="btn btn-ghost btn-sm" data-media-action="clear-filters">${icon('x')}<span>Filter zurücksetzen</span></button>
          </div>
        </div>
      </div>
      <div data-media-selection></div>
      <div data-media-content aria-live="polite">
        <div class="media-loading-grid">
          ${Array.from({ length: 8 }).map(() => '<div class="skeleton"></div>').join('')}
        </div>
      </div>
    </div>`);

  const cameraSelect = node.querySelector('[data-media-camera]');
  const dateInput = node.querySelector('[data-media-date]');
  const searchInput = node.querySelector('[data-media-search]');
  const selectionEl = node.querySelector('[data-media-selection]');
  const contentEl = node.querySelector('[data-media-content]');
  const timelapseBtn = node.querySelector('[data-action="timelapse"]');
  const refreshBtn = node.querySelector('[data-action="refresh"]');

  cameraSelect.value = cameraId;

  let items = [];
  let nextCursor = null;
  let loading = false;
  let loadError = null;
  let loadedOnce = false;
  let selection = new Set();
  let filterDate = '';
  let searchQuery = '';
  let destroyed = false;
  let viewer = null;

  const currentCamera = () => cameras.find((c) => String(c.id) === String(cameraId)) || cameras[0];

  function displayedItems() {
    return items.filter((item) => {
      if (filterDate && dateFromItem(item) !== filterDate) return false;
      if (searchQuery) {
        const q = searchQuery.toLowerCase();
        const haystack = `${item.name || ''} ${item.path || ''}`.toLowerCase();
        if (!haystack.includes(q)) return false;
      }
      return true;
    });
  }

  function syncUrl() {
    const params = new URLSearchParams();
    params.set('camera', cameraId);
    params.set('kind', kind);
    window.history.replaceState({}, '', `/media?${params.toString()}`);
  }

  function updateTimelapseButton() {
    timelapseBtn.hidden = !(isAdmin && kind === 'pictures');
  }

  function renderSelectionBar(visible) {
    if (!selection.size) {
      selectionEl.innerHTML = '';
      return;
    }
    selectionEl.innerHTML = `
      <div class="media-selection-bar" role="status">
        <span class="grow">${selection.size} ausgewählt</span>
        <button type="button" class="btn btn-sm" data-media-action="select-all-visible">Alle sichtbaren auswählen</button>
        <button type="button" class="btn btn-sm btn-ghost" data-media-action="clear-selection">Auswahl aufheben</button>
        <button type="button" class="btn btn-sm" data-media-action="download-selected">${icon('download')}<span>Herunterladen</span></button>
        ${isAdmin ? `<button type="button" class="btn btn-sm btn-danger" data-media-action="delete-selected">${icon('trash')}<span>Löschen</span></button>` : ''}
      </div>`;
  }

  function cardHtml(item, index, selected) {
    const isMovie = item.kind === 'movies';
    const fallbackIcon = isMovie ? 'film' : 'image';
    const timeLabel = item.mtime ? fmtTime(item.mtime) : '';
    const duration = isMovie && item.duration_seconds ? `<span class="media-duration">${icon('play')}${esc(fmtDuration(item.duration_seconds))}</span>` : '';
    const movieBadge = isMovie ? `<span class="media-duration" style="left:6px;right:auto;bottom:6px">${icon('film')}Video</span>` : '';
    return `
      <article class="media-card ${selected ? 'is-selected' : ''}" data-media-path="${esc(item.path)}" data-index="${index}">
        ${isAdmin ? `<label class="media-select-check" title="Auswählen">
          <input type="checkbox" data-media-check ${selected ? 'checked' : ''} aria-label="${esc(item.name || 'Datei')} auswählen">
        </label>` : ''}
        <button type="button" class="media-thumb-btn" data-media-open aria-label="${esc(item.name || 'Datei')} öffnen">
          <img class="media-thumb" src="${esc(item.thumbnail_url || '')}" alt="" loading="lazy" decoding="async">
          <span class="media-thumb-fallback" hidden>${icon(fallbackIcon)}</span>
          ${movieBadge}
          ${duration}
        </button>
        <div class="media-card-meta">
          <span class="media-name" title="${esc(item.name || '')}">${esc(item.name || '–')}</span>
          <span class="media-sub"><span>${esc(timeLabel)}</span><span>${esc(fmtBytes(item.size_bytes))}</span></span>
        </div>
        <div class="media-card-actions">
          <a class="icon-button" href="${esc(mediaDownloadUrl(item))}" download data-native title="Herunterladen" aria-label="${esc(item.name || 'Datei')} herunterladen">${icon('download')}</a>
          ${isAdmin ? `<button type="button" class="icon-button" data-media-delete title="Löschen" aria-label="${esc(item.name || 'Datei')} löschen">${icon('trash')}</button>` : '<span class="grow"></span>'}
        </div>
      </article>`;
  }

  function renderContent() {
    const visible = displayedItems();
    renderSelectionBar();
    const filterActive = Boolean(filterDate || searchQuery);

    if (loading && !items.length) {
      contentEl.innerHTML = `
        <div class="media-loading-grid" aria-busy="true" aria-label="Medien werden geladen">
          ${Array.from({ length: 8 }).map(() => '<div class="skeleton"></div>').join('')}
        </div>`;
      return;
    }

    if (loadError && !items.length) {
      contentEl.innerHTML = `
        <div class="error-state" role="alert">
          <div class="empty-icon">${icon('alertTriangle')}</div>
          <div class="empty-title">Medien konnten nicht geladen werden</div>
          <div class="empty-text">${esc(loadError)}</div>
          <button type="button" class="btn" data-media-action="retry">${icon('refresh')}<span>Erneut versuchen</span></button>
        </div>`;
      return;
    }

    if (!visible.length) {
      contentEl.innerHTML = emptyStateHtml({
        iconName: filterActive ? 'search' : (kind === 'movies' ? 'film' : 'image'),
        title: filterActive ? 'Keine Treffer für die aktuellen Filter' : `Noch keine ${kindLabel(kind)} vorhanden`,
        text: filterActive
          ? 'Passe Datum oder Suchbegriff an oder lade weitere Einträge.'
          : 'Aufnahmen erscheinen hier automatisch, sobald die Kamera Bilder oder Videos aufzeichnet.',
        actionHtml: filterActive
          ? `<button type="button" class="btn" data-media-action="clear-filters">${icon('x')}<span>Filter zurücksetzen</span></button>`
          : (isAdmin ? `<a class="btn" href="/cameras/${encodeURIComponent(cameraId)}/pictures">${icon('settings')}<span>Kamera-Einstellungen</span></a>` : ''),
      }) + (nextCursor ? `<div class="media-load-more"><button type="button" class="btn" data-media-action="load-more">${icon('chevronDown')}<span>Mehr laden</span></button></div>` : '');
      return;
    }

    // Group by date (items are already newest-first).
    const groups = new Map();
    visible.forEach((item, index) => {
      const date = dateFromItem(item) || 'unbekannt';
      if (!groups.has(date)) groups.set(date, []);
      groups.get(date).push({ item, index });
    });

    const groupsHtml = Array.from(groups.entries()).map(([date, entries]) => `
      <section class="date-group" aria-label="Aufnahmen vom ${esc(date)}">
        <div class="date-group-head">
          <h2 class="date-group-title">${icon('calendar')}<span>${esc(fmtDateHeading(date === 'unbekannt' ? '' : date))}</span><span class="count">${entries.length} ${entries.length === 1 ? 'Eintrag' : 'Einträge'}</span></h2>
          <div class="date-group-actions">
            <a class="btn btn-sm" href="${esc(zipUrl(cameraId, kind, date === 'unbekannt' ? '' : date))}" download data-native title="Alle Einträge dieses Tages als ZIP">${icon('archive')}<span>ZIP</span></a>
            ${isAdmin && date !== 'unbekannt' ? `<button type="button" class="btn btn-sm btn-danger" data-media-group-delete="${esc(date)}" title="Alle Einträge dieses Tages löschen">${icon('trash')}<span>Tag löschen</span></button>` : ''}
          </div>
        </div>
        <div class="media-grid">
          ${entries.map(({ item, index }) => cardHtml(item, index, selection.has(item.path))).join('')}
        </div>
      </section>`).join('');

    const filterHint = filterActive
      ? `<div class="alert alert-info" style="margin-bottom:14px">${icon('info')}<div class="grow">Datum- und Suchfilter wirken auf die bereits geladenen Einträge${nextCursor ? '. Lade weitere Einträge, um ältere Aufnahmen einzubeziehen.' : '.'}</div></div>`
      : '';
    const loadErrorHtml = loadError ? `<div class="alert alert-danger" style="margin-bottom:14px">${icon('alertCircle')}<div class="grow">${esc(loadError)}</div></div>` : '';
    const footerHtml = nextCursor
      ? `<div class="media-load-more"><button type="button" class="btn" data-media-action="load-more" ${loading ? 'disabled' : ''}>${loading ? '<span class="spinner" aria-hidden="true"></span>' : icon('chevronDown')}<span>${loading ? 'Lade weitere …' : 'Mehr laden'}</span></button></div>`
      : (items.length >= PAGE_LIMIT ? '<div class="media-load-more text-xs muted">Alle Einträge geladen.</div>' : '');

    contentEl.innerHTML = `${filterHint}${loadErrorHtml}${groupsHtml}${footerHtml}`;
    contentEl.querySelectorAll('.media-thumb').forEach((img) => {
      img.addEventListener('error', () => {
        img.hidden = true;
        const fb = img.parentElement?.querySelector('.media-thumb-fallback');
        if (fb) fb.hidden = false;
      }, { once: true });
    });
  }

  async function loadPage({ reset = true } = {}) {
    if (loading) return;
    loading = true;
    loadError = null;
    if (reset) {
      items = [];
      nextCursor = null;
      selection.clear();
      loadedOnce = false;
    }
    renderContent();
    try {
      const data = await api(`/cameras/${encodeURIComponent(cameraId)}/media`, {
        query: { kind, limit: PAGE_LIMIT, cursor: reset ? undefined : (nextCursor || undefined) },
      });
      if (destroyed) return;
      const pageItems = Array.isArray(data?.items) ? data.items : [];
      const seen = new Set(items.map((it) => it.path));
      for (const item of pageItems) {
        if (item && item.path && !seen.has(item.path)) {
          items.push(item);
          seen.add(item.path);
        }
      }
      nextCursor = data?.next_cursor || null;
      loadedOnce = true;
    } catch (err) {
      if (destroyed || err?.name === 'AbortError') return;
      loadError = err?.message || 'Medien konnten nicht geladen werden.';
      if (err?.name !== 'AbortError') {
        // Keep page usable; inline error state is rendered.
      }
    } finally {
      loading = false;
      if (!destroyed) {
        renderContent();
        if (pendingPath && loadedOnce) {
          const targetPath = pendingPath;
          pendingPath = null;
          const visible = displayedItems();
          const index = visible.findIndex((it) => it.path === targetPath);
          if (index >= 0) openViewerAt(visible, index);
          else toastInfo('Die angeforderte Aufnahme ist nicht in den neuesten Einträgen enthalten.');
        }
      }
    }
  }

  function openViewerAt(visible, index) {
    viewer = openMediaViewer({
      items: visible,
      index,
      onDelete: async (item) => {
        const confirmed = await confirmDialog({
          title: 'Aufnahme löschen?',
          message: `„${item.name || item.path}“ wird dauerhaft gelöscht.`,
          confirmText: 'Löschen',
          danger: true,
        });
        if (!confirmed) return false;
        try {
          const res = await api(`/cameras/${encodeURIComponent(cameraId)}/media/delete`, { method: 'POST', body: { paths: [item.path] } });
          items = items.filter((it) => it.path !== item.path);
          selection.delete(item.path);
          renderContent();
          const count = res?.deleted ?? 1;
          toastSuccess(`${count} Datei gelöscht.`);
          return true;
        } catch (err) {
          toastError(err?.message || 'Löschen fehlgeschlagen.');
          throw err;
        }
      },
    });
  }

  async function deleteSelected() {
    const paths = Array.from(selection);
    if (!paths.length) return;
    const confirmed = await confirmDialog({
      title: `${paths.length} ${paths.length === 1 ? 'Datei' : 'Dateien'} löschen?`,
      message: 'Die ausgewählten Aufnahmen werden dauerhaft vom Server gelöscht. Dies kann nicht rückgängig gemacht werden.',
      confirmText: 'Endgültig löschen',
      danger: true,
    });
    if (!confirmed) return;
    try {
      const res = await api(`/cameras/${encodeURIComponent(cameraId)}/media/delete`, { method: 'POST', body: { paths } });
      const removed = new Set(paths);
      items = items.filter((it) => !removed.has(it.path));
      selection.clear();
      renderContent();
      const count = res?.deleted ?? paths.length;
      toastSuccess(`${count} ${count === 1 ? 'Datei' : 'Dateien'} gelöscht.`);
    } catch (err) {
      toastError(err?.message || 'Löschen fehlgeschlagen.');
    }
  }

  async function deleteDateGroup(date) {
    const confirmed = await confirmDialog({
      title: `Alle ${kindLabel(kind)} vom ${date} löschen?`,
      message: `Alle ${kindLabel(kind)} dieser Kamera aus dem Datum ${date} werden dauerhaft gelöscht.`,
      confirmText: 'Tag löschen',
      danger: true,
    });
    if (!confirmed) return;
    try {
      const res = await api(`/cameras/${encodeURIComponent(cameraId)}/media/delete`, {
        method: 'POST',
        body: { all: true, kind, date },
      });
      items = items.filter((it) => dateFromItem(it) !== date);
      for (const p of Array.from(selection)) {
        if (!items.some((it) => it.path === p)) selection.delete(p);
      }
      renderContent();
      const count = res?.deleted ?? 0;
      toastSuccess(`${count} ${count === 1 ? 'Datei' : 'Dateien'} gelöscht.`);
    } catch (err) {
      toastError(err?.message || 'Löschen fehlgeschlagen.');
    }
  }

  function downloadSelected() {
    const visible = displayedItems().filter((it) => selection.has(it.path));
    if (!visible.length) return;
    visible.forEach((item, idx) => {
      setTimeout(() => triggerDownload(mediaDownloadUrl(item)), idx * 120);
    });
    toastInfo(`${visible.length} Download${visible.length === 1 ? '' : 's'} gestartet.`);
  }

  function openTimelapseDialog() {
    const cam = currentCamera();
    const builder = createTimelapseBuilder({ cameraId, defaultFps: cam?.timelapse?.fps || 15 });
    openDialog({
      title: `Timelapse erstellen · ${cam?.name || `Kamera ${cameraId}`}`,
      iconName: 'film',
      size: 'lg',
      content: builder.node,
    });
  }

  // ---- Event wiring ----
  cameraSelect.addEventListener('change', () => {
    cameraId = cameraSelect.value;
    selection.clear();
    filterDate = '';
    searchQuery = '';
    dateInput.value = '';
    searchInput.value = '';
    syncUrl();
    loadPage({ reset: true });
  });

  dateInput.addEventListener('change', () => {
    filterDate = dateInput.value;
    renderContent();
  });
  searchInput.addEventListener('input', () => {
    searchQuery = searchInput.value.trim();
    renderContent();
  });

  node.addEventListener('click', async (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;

    const kindBtn = target.closest('[data-media-kind]');
    if (kindBtn) {
      const nextKind = kindBtn.dataset.mediaKind;
      if (nextKind === kind) return;
      kind = nextKind;
      store.rememberMediaKind(kind);
      node.querySelectorAll('[data-media-kind]').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.mediaKind === kind)));
      selection.clear();
      filterDate = '';
      searchQuery = '';
      dateInput.value = '';
      searchInput.value = '';
      updateTimelapseButton();
      syncUrl();
      loadPage({ reset: true });
      return;
    }

    if (target.closest('[data-action="timelapse"]')) {
      openTimelapseDialog();
      return;
    }

    if (target.closest('[data-action="refresh"]')) {
      setBusy(refreshBtn, true);
      await loadPage({ reset: true });
      setBusy(refreshBtn, false);
      if (!loadError) toastSuccess('Medienliste aktualisiert.');
      return;
    }

    const actionBtn = target.closest('[data-media-action]');
    if (actionBtn) {
      const action = actionBtn.dataset.mediaAction;
      if (action === 'clear-filters') {
        filterDate = '';
        searchQuery = '';
        dateInput.value = '';
        searchInput.value = '';
        renderContent();
      } else if (action === 'retry') {
        loadPage({ reset: true });
      } else if (action === 'load-more') {
        loadPage({ reset: false });
      } else if (action === 'select-all-visible') {
        for (const item of displayedItems()) selection.add(item.path);
        renderContent();
      } else if (action === 'clear-selection') {
        selection.clear();
        renderContent();
      } else if (action === 'download-selected') {
        downloadSelected();
      } else if (action === 'delete-selected') {
        deleteSelected();
      }
      return;
    }

    const groupDeleteBtn = target.closest('[data-media-group-delete]');
    if (groupDeleteBtn) {
      deleteDateGroup(groupDeleteBtn.dataset.mediaGroupDelete);
      return;
    }

    const card = target.closest('[data-media-path]');
    if (card) {
      const path = card.dataset.mediaPath;
      if (target.closest('[data-media-delete]')) {
        const item = items.find((it) => it.path === path);
        if (!item) return;
        const confirmed = await confirmDialog({
          title: 'Aufnahme löschen?',
          message: `„${item.name || item.path}“ wird dauerhaft gelöscht.`,
          confirmText: 'Löschen',
          danger: true,
        });
        if (!confirmed) return;
        try {
          const res = await api(`/cameras/${encodeURIComponent(cameraId)}/media/delete`, { method: 'POST', body: { paths: [path] } });
          items = items.filter((it) => it.path !== path);
          selection.delete(path);
          renderContent();
          const count = res?.deleted ?? 1;
          toastSuccess(`${count} Datei gelöscht.`);
        } catch (err) {
          toastError(err?.message || 'Löschen fehlgeschlagen.');
        }
        return;
      }
      if (target.closest('[data-media-open]')) {
        const visible = displayedItems();
        const index = visible.findIndex((it) => it.path === path);
        if (index >= 0) openViewerAt(visible, index);
      }
    }
  });

  node.addEventListener('change', (event) => {
    const check = event.target instanceof Element ? event.target.closest('[data-media-check]') : null;
    if (!check) return;
    const card = check.closest('[data-media-path]');
    if (!card) return;
    const path = card.dataset.mediaPath;
    if (check.checked) selection.add(path);
    else selection.delete(path);
    renderContent();
  });

  updateTimelapseButton();
  syncUrl();

  // Initial load: fetch directly so main can show the page skeleton meanwhile.
  await loadPage({ reset: true });
  if (signal?.aborted) {
    destroyed = true;
    return { node: el('<div></div>') };
  }

  return {
    node,
    title: 'Medien',
    context: { section: 'Medien', detail: `${currentCamera()?.name || `Kamera ${cameraId}`} · ${kindLabel(kind)}` },
    cleanup() {
      destroyed = true;
    },
  };
}
