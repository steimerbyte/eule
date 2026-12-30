// Media lightbox & video player dialog with keyboard navigation and picture slideshow.
import { openDialog } from '../dialog.js';
import { el, esc } from '../dom.js';
import { icon } from '../icons.js';
import { fmtBytes, fmtDateTime, fmtDuration } from '../format.js';

const SLIDESHOW_INTERVALS = [2, 3, 5, 10];

export function mediaDownloadUrl(item) {
  const base = item?.url || '';
  if (!base) return '#';
  if (base.includes('download=1')) return base;
  return `${base}${base.includes('?') ? '&' : '?'}download=1`;
}

function isVideoItem(item) {
  return item?.kind === 'movies' || /\.(mp4|mkv|webm|mov|avi)(\?|$)/i.test(item?.name || '');
}

export function openMediaViewer({ items, index = 0, onDelete = null, title = '' }) {
  const list = Array.isArray(items) ? items.filter(Boolean) : [];
  if (!list.length) return null;
  let current = Math.max(0, Math.min(index, list.length - 1));
  let slideshowPlaying = false;
  let slideshowIntervalSeconds = 3;
  let slideshowTimer = null;

  const content = el('<div class="stack-3" data-viewer-root></div>');
  const footer = el('<div class="flex wrap grow" style="justify-content:space-between;gap:8px;width:100%" data-viewer-footer></div>');

  let controller = null;
  let keyHandler = null;
  let setDialogTitle = () => {};

  const clearSlideshowTimer = () => {
    if (slideshowTimer) {
      clearTimeout(slideshowTimer);
      slideshowTimer = null;
    }
  };

  const scheduleSlideshow = () => {
    clearSlideshowTimer();
    const item = list[current];
    if (!slideshowPlaying || !item || isVideoItem(item) || list.length <= 1) return;
    slideshowTimer = setTimeout(() => {
      slideshowTimer = null;
      if (!controller?.dialog?.open || !slideshowPlaying) return;
      go(1);
    }, slideshowIntervalSeconds * 1000);
  };

  const syncSlideshowUi = () => {
    const bar = content.querySelector('[data-viewer-slideshow]');
    if (!bar) return;
    const active = slideshowPlaying && !isVideoItem(list[current]) && list.length > 1;
    bar.classList.toggle('is-playing', active);
    const toggle = bar.querySelector('[data-viewer-slideshow-toggle]');
    if (toggle) {
      toggle.setAttribute('aria-pressed', String(active));
      toggle.innerHTML = `${icon(active ? 'pause' : 'play')}<span>${active ? 'Pausieren' : 'Abspielen'}</span>`;
      toggle.title = active ? 'Diashow pausieren (Leertaste)' : 'Diashow starten (Leertaste)';
      toggle.disabled = list.length <= 1;
    }
    const select = bar.querySelector('[data-viewer-interval]');
    if (select) select.value = String(slideshowIntervalSeconds);
  };

  const toggleSlideshow = () => {
    const item = list[current];
    if (!item || isVideoItem(item) || list.length <= 1) return;
    slideshowPlaying = !slideshowPlaying;
    syncSlideshowUi();
    if (slideshowPlaying) scheduleSlideshow();
    else clearSlideshowTimer();
  };

  const renderCurrent = () => {
    const item = list[current];
    const isVideo = isVideoItem(item);
    const url = item.url || '';
    const poster = item.thumbnail_url ? ` poster="${esc(item.thumbnail_url)}"` : '';
    const canSlideshow = !isVideo && list.length > 1;
    content.innerHTML = `
      <div class="viewer-media-wrap">
        ${isVideo
          ? `<video controls preload="metadata" playsinline ${poster} src="${esc(url)}" aria-label="${esc(item.name || 'Video')}"></video>`
          : `<img src="${esc(url)}" alt="${esc(item.name || 'Aufnahme')}" loading="eager">`}
      </div>
      ${canSlideshow ? `
        <div class="viewer-slideshow" data-viewer-slideshow role="group" aria-label="Diashow steuern">
          <span class="viewer-slideshow-label">${icon('timer')}<span>Diashow</span></span>
          <button type="button" class="btn btn-sm" data-viewer-slideshow-toggle aria-pressed="${slideshowPlaying}" title="${slideshowPlaying ? 'Diashow pausieren (Leertaste)' : 'Diashow starten (Leertaste)'}">${icon(slideshowPlaying ? 'pause' : 'play')}<span>${slideshowPlaying ? 'Pausieren' : 'Abspielen'}</span></button>
          <label class="viewer-slideshow-interval">
            <span>Intervall</span>
            <select class="select" data-viewer-interval aria-label="Diashow-Intervall">
              ${SLIDESHOW_INTERVALS.map((seconds) => `<option value="${seconds}" ${seconds === slideshowIntervalSeconds ? 'selected' : ''}>${seconds} s</option>`).join('')}
            </select>
          </label>
        </div>` : ''}
      <div class="viewer-nav">
        <button type="button" class="btn btn-sm" data-viewer-prev ${list.length <= 1 ? 'disabled' : ''}>${icon('chevronLeft')}<span>Zurück</span></button>
        <div class="viewer-meta">
          <span class="mono truncate" title="${esc(item.name || '')}">${esc(item.name || '')}</span>
          <span>·</span>
          <span>${esc(fmtDateTime(item.mtime || item.date))}</span>
          ${item.size_bytes ? `<span>·</span><span>${esc(fmtBytes(item.size_bytes))}</span>` : ''}
          ${item.duration_seconds ? `<span>·</span><span>${esc(fmtDuration(item.duration_seconds))}</span>` : ''}
          <span>·</span>
          <span>${current + 1} / ${list.length}</span>
        </div>
        <button type="button" class="btn btn-sm" data-viewer-next ${list.length <= 1 ? 'disabled' : ''}><span>Weiter</span>${icon('chevronRight')}</button>
      </div>`;
    setDialogTitle(titleEl());

    content.querySelector('[data-viewer-prev]')?.addEventListener('click', () => go(-1));
    content.querySelector('[data-viewer-next]')?.addEventListener('click', () => go(1));
    content.querySelector('[data-viewer-slideshow-toggle]')?.addEventListener('click', toggleSlideshow);
    content.querySelector('[data-viewer-interval]')?.addEventListener('change', (event) => {
      const next = Number(event.target.value);
      slideshowIntervalSeconds = SLIDESHOW_INTERVALS.includes(next) ? next : 3;
      if (slideshowPlaying) scheduleSlideshow();
    });
    syncSlideshowUi();

    footer.innerHTML = `
      <div class="flex wrap grow" style="gap:8px;justify-content:space-between;width:100%">
        <div class="flex wrap" style="gap:8px">
          <a class="btn btn-sm" href="${esc(mediaDownloadUrl(item))}" download data-native>${icon('download')}<span>Herunterladen</span></a>
          ${onDelete ? `<button type="button" class="btn btn-sm btn-danger" data-viewer-delete>${icon('trash')}<span>Löschen</span></button>` : ''}
        </div>
        <button type="button" class="btn btn-sm" data-viewer-close>${icon('x')}<span>Schließen</span></button>
      </div>`;
    footer.querySelector('[data-viewer-close]')?.addEventListener('click', () => controller?.close('dismiss'));
    footer.querySelector('[data-viewer-delete]')?.addEventListener('click', async () => {
      const btn = footer.querySelector('[data-viewer-delete]');
      if (btn) btn.disabled = true;
      try {
        const removed = await onDelete(item);
        if (removed === false) {
          if (btn) btn.disabled = false;
          return;
        }
        clearSlideshowTimer();
        content.querySelector('video')?.pause();
        list.splice(current, 1);
        if (!list.length) {
          controller?.close('deleted');
          return;
        }
        if (current >= list.length) current = list.length - 1;
        if (isVideoItem(list[current])) slideshowPlaying = false;
        renderCurrent();
        if (slideshowPlaying) scheduleSlideshow();
      } catch (err) {
        if (btn) btn.disabled = false;
        throw err;
      }
    });
  };

  const go = (delta) => {
    const next = (current + delta + list.length) % list.length;
    if (next === current) return;
    content.querySelector('video')?.pause();
    current = next;
    if (isVideoItem(list[current])) slideshowPlaying = false;
    renderCurrent();
    if (slideshowPlaying) scheduleSlideshow();
    else clearSlideshowTimer();
  };

  const titleEl = () => {
    const item = list[current];
    const isVideo = isVideoItem(item);
    return `${title || (isVideo ? 'Video' : 'Bild')} · ${current + 1} von ${list.length}`;
  };

  renderCurrent();

  controller = openDialog({
    title: titleEl(),
    iconName: list[current]?.kind === 'movies' ? 'film' : 'image',
    size: 'xl',
    content,
    footer,
    onClose: () => {
      slideshowPlaying = false;
      clearSlideshowTimer();
      content.querySelector('video')?.pause();
      if (keyHandler) document.removeEventListener('keydown', keyHandler);
    },
  });

  setDialogTitle = (text) => controller?.setTitle(text);

  keyHandler = (event) => {
    if (!controller?.dialog?.open) return;
    const target = event.target instanceof Element ? event.target : null;
    const tag = target?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    if (event.key === 'ArrowLeft') {
      event.preventDefault();
      go(-1);
      controller.setTitle(titleEl());
    } else if (event.key === 'ArrowRight') {
      event.preventDefault();
      go(1);
      controller.setTitle(titleEl());
    } else if (event.key === ' ' || event.key === 'Spacebar' || event.code === 'Space') {
      if (target?.closest('button, a, input, select, textarea')) return;
      if (!content.querySelector('[data-viewer-slideshow]')) return;
      event.preventDefault();
      toggleSlideshow();
    }
  };
  document.addEventListener('keydown', keyHandler);
  return controller;
}
