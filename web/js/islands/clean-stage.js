// Clean/zen view: full-viewport black stage with the camera image only, free zoom/pan,
// snapshot fallback and an auto-fading restore HUD. Esc/F restores the normal UI.
import { el, esc, loadImageWithRetry } from '../dom.js';
import { icon } from '../icons.js';

const MIN_SCALE = 1;
const MAX_SCALE = 8;
const ZOOM_STEP = 1.25;
const TOGGLE_SCALE = 2.5;
const HUD_IDLE_MS = 2800;

let activeClose = null;

function clamp(value, min, max) {
  return Math.max(min, Math.min(max, value));
}

/**
 * openCleanStage({ camera, streamUrl, snapshotUrl, unavailableReason, onExit })
 * Returns { close } and closes any previously open clean stage.
 */
export function openCleanStage({ camera, streamUrl = '', snapshotUrl = '', unavailableReason = '', onExit = null } = {}) {
  if (typeof activeClose === 'function') activeClose();

  const camName = camera?.name || `Kamera ${camera?.id ?? ''}`.trim();
  const opener = document.activeElement;
  const appRoot = document.getElementById('app');
  const prevAriaHidden = appRoot?.getAttribute('aria-hidden') ?? null;
  const compactTouch = window.matchMedia('(max-width: 720px), (pointer: coarse)').matches;
  const tipText = compactTouch
    ? 'Ziehen zum Verschieben · Pinch oder Doppeltipp zum Zoomen · Tippen → UI einblenden'
    : 'Ziehen zum Verschieben · Mausrad oder Pinch zum Zoomen · Doppelklick/-tap 100 %/250 % · Esc/F beendet';
  const suppressedPortals = [];

  let destroyed = false;
  let scale = 1;
  let tx = 0;
  let ty = 0;
  let animTimer = null;
  let hudTimer = null;
  let snapshotTimer = null;
  let snapshotRetry = null;
  let sourceMode = 'stream';
  let lastHudShow = 0;
  let lastPointerType = 'mouse';
  let lastTap = { time: 0, x: 0, y: 0 };
  const pointers = new Map();
  let drag = null;
  let pinch = null;

  const overlay = el(`
    <div class="clean-stage" role="dialog" aria-modal="true" aria-label="Kamera ${esc(camName)} – freie Ansicht" tabindex="-1" data-clean-stage data-clean-source="stream" data-scale="1" data-tx="0" data-ty="0">
      <div class="clean-viewport" data-clean-viewport>
        <img class="clean-img is-hidden" alt="Live-Bild ${esc(camName)}" decoding="async" draggable="false">
        <div class="clean-placeholder" data-clean-placeholder hidden></div>
      </div>
      <div class="clean-hud is-faded" data-clean-hud role="toolbar" aria-label="Ansicht steuern">
        <button type="button" class="clean-hud-btn" data-clean-zoom-out aria-label="Verkleinern" title="Verkleinern (−)">${icon('minus')}</button>
        <button type="button" class="clean-zoom-readout" data-clean-reset title="Zoom zurücksetzen (0)" aria-label="Zoom zurücksetzen">100 %</button>
        <button type="button" class="clean-hud-btn" data-clean-zoom-in aria-label="Vergrößern" title="Vergrößern (+)">${icon('plus')}</button>
        <span class="clean-hud-sep" aria-hidden="true"></span>
        <button type="button" class="clean-hud-btn clean-exit" data-clean-exit title="${compactTouch ? 'Ansicht beenden' : 'Ansicht beenden – UI einblenden (Esc / F)'}" aria-label="Ansicht beenden">${icon('x')}<span>Beenden</span></button>
      </div>
      <div class="clean-tip is-faded" data-clean-tip aria-hidden="true">${esc(tipText)}</div>
    </div>`);

  const viewport = overlay.querySelector('[data-clean-viewport]');
  const img = overlay.querySelector('.clean-img');
  const placeholder = overlay.querySelector('[data-clean-placeholder]');
  const hud = overlay.querySelector('[data-clean-hud]');
  const tip = overlay.querySelector('[data-clean-tip]');
  const zoomReadout = overlay.querySelector('[data-clean-reset]');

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

  function showUnavailable() {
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
    img.classList.remove('is-hidden');
    placeholder.hidden = true;
  });
  img.addEventListener('error', () => {
    if (destroyed) return;
    if (sourceMode === 'stream') enterSnapshotMode();
    else if (!snapshotRetry) showUnavailable();
  });

  if (streamUrl) {
    sourceMode = 'stream';
    overlay.dataset.cleanSource = 'stream';
    const sep = streamUrl.includes('?') ? '&' : '?';
    img.src = `${streamUrl}${sep}t=${Date.now()}`;
  } else {
    enterSnapshotMode();
  }

  // ---------- transform / zoom / pan ----------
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
        if (!destroyed) img.classList.remove('is-animating');
      }, 200);
    } else {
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
  }

  function viewportCenter() {
    const rect = viewport.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  }

  function zoomAt(targetScale, clientX, clientY, animate = false) {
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
    tx += dx;
    ty += dy;
    clampPan();
    applyTransform(true);
  }

  // ---------- HUD visibility ----------
  function setHudVisible(visible) {
    hud.classList.toggle('is-faded', !visible);
    tip.classList.toggle('is-faded', !visible);
  }

  function scheduleHudFade(delay = HUD_IDLE_MS) {
    clearTimeout(hudTimer);
    hudTimer = setTimeout(() => {
      if (destroyed) return;
      if (hud.matches(':hover') || hud.contains(document.activeElement)) {
        scheduleHudFade(1200);
        return;
      }
      setHudVisible(false);
    }, delay);
  }

  function showHud() {
    if (destroyed) return;
    setHudVisible(true);
    scheduleHudFade();
  }

  hud.addEventListener('pointerenter', () => {
    clearTimeout(hudTimer);
    setHudVisible(true);
  });
  hud.addEventListener('pointerleave', () => scheduleHudFade(900));
  hud.addEventListener('focusin', () => {
    clearTimeout(hudTimer);
    setHudVisible(true);
  });
  hud.addEventListener('focusout', () => scheduleHudFade(1500));

  // ---------- wheel zoom ----------
  function onWheel(event) {
    event.preventDefault();
    const factor = Math.exp(-event.deltaY * (event.deltaMode === 1 ? 0.04 : 0.0015));
    zoomAt(scale * factor, event.clientX, event.clientY, false);
    showHud();
  }
  viewport.addEventListener('wheel', onWheel, { passive: false });

  // ---------- pointer pan / pinch / double tap ----------
  function onPointerDown(event) {
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    lastPointerType = event.pointerType || 'mouse';
    event.preventDefault();
    try { viewport.setPointerCapture(event.pointerId); } catch { /* ignore */ }
    pointers.set(event.pointerId, {
      x: event.clientX,
      y: event.clientY,
      startX: event.clientX,
      startY: event.clientY,
      startT: performance.now(),
      moved: false,
    });
    showHud();
    if (pointers.size === 1) {
      drag = { x: event.clientX, y: event.clientY, tx, ty };
      pinch = null;
      viewport.classList.add('is-dragging');
      img.classList.remove('is-animating');
    } else if (pointers.size === 2) {
      const [a, b] = [...pointers.values()];
      drag = null;
      pinch = {
        dist: Math.hypot(a.x - b.x, a.y - b.y) || 1,
        scale,
        tx,
        ty,
        cx: (a.x + b.x) / 2,
        cy: (a.y + b.y) / 2,
      };
    }
  }

  function onPointerMove(event) {
    const p = pointers.get(event.pointerId);
    if (!p) return;
    p.x = event.clientX;
    p.y = event.clientY;
    if (Math.hypot(event.clientX - p.startX, event.clientY - p.startY) > 8) p.moved = true;

    if (pointers.size === 1 && drag) {
      if (scale > 1.001) {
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
    const p = pointers.get(event.pointerId);
    if (!p) return;
    pointers.delete(event.pointerId);
    try { viewport.releasePointerCapture(event.pointerId); } catch { /* ignore */ }
    if (pointers.size === 0) {
      viewport.classList.remove('is-dragging');
      drag = null;
      pinch = null;
      const duration = performance.now() - p.startT;
      const wasTap = !p.moved && duration < 300 && event.type === 'pointerup';
      if (wasTap && lastPointerType !== 'mouse') {
        const now = performance.now();
        const isDoubleTap = now - lastTap.time < 340 && Math.hypot(event.clientX - lastTap.x, event.clientY - lastTap.y) < 44;
        if (isDoubleTap) {
          lastTap = { time: 0, x: 0, y: 0 };
          toggleZoomAt(event.clientX, event.clientY);
        } else {
          lastTap = { time: now, x: event.clientX, y: event.clientY };
          showHud();
        }
      } else if (wasTap) {
        showHud();
      }
    } else if (pointers.size === 1) {
      const [only] = [...pointers.values()];
      drag = { x: only.x, y: only.y, tx, ty };
      pinch = null;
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

  // Reveal HUD on pointer movement anywhere on the stage (auto-fades again).
  overlay.addEventListener('pointermove', (event) => {
    if (event.pointerType === 'touch') return;
    const now = performance.now();
    if (now - lastHudShow > 120) {
      lastHudShow = now;
      showHud();
    }
  }, { passive: true });
  overlay.addEventListener('pointerdown', (event) => {
    if (event.pointerType === 'touch') showHud();
  }, { passive: true });

  // ---------- keyboard ----------
  function onKeyDown(event) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const key = event.key;
    const handled = ['Escape', 'f', 'F', '+', '=', '-', '_', '0', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(key);
    if (!handled) return;
    event.preventDefault();
    event.stopPropagation();
    if (key === 'Escape' || key === 'f' || key === 'F') {
      close();
      return;
    }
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
    if (!btn) return;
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
    }
  });

  function onResize() {
    clampPan();
    applyTransform(false);
  }
  window.addEventListener('resize', onResize);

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
    clearTimeout(hudTimer);
    clearTimeout(animTimer);
    clearInterval(snapshotTimer);
    snapshotRetry?.cancel();
    snapshotRetry = null;
    document.removeEventListener('keydown', onKeyDown, true);
    window.removeEventListener('resize', onResize);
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
  applyTransform(false);
  overlay.focus({ preventScroll: true });
  requestAnimationFrame(() => {
    if (destroyed) return;
    setHudVisible(true);
    scheduleHudFade(3200);
  });

  return { close };
}
