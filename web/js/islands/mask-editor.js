// Privacy mask editor: 32x18 clickable/drag grid with preview overlay.
import { el, uid, loadImageWithRetry } from '../dom.js';
import { icon } from '../icons.js';

const DEFAULT_COLS = 32;
const DEFAULT_ROWS = 18;

export function createMaskEditor({
  maskCols = DEFAULT_COLS,
  maskRows = DEFAULT_ROWS,
  initialCells = [],
  snapshotUrl = '',
  snapshotAttempts = 4,
  onChange = null,
} = {}) {
  const cols = Number(maskCols) || DEFAULT_COLS;
  const rows = Number(maskRows) || DEFAULT_ROWS;
  const total = cols * rows;
  const cells = new Uint8Array(total);
  const maxIndex = Math.max(cols, rows);

  const normalized = [];
  for (const value of initialCells || []) {
    const idx = Number(value);
    if (Number.isInteger(idx) && idx >= 0 && idx < total) {
      cells[idx] = 1;
      normalized.push(idx);
    }
  }

  const gridId = uid('mask-grid');
  const node = el(`
    <div class="mask-editor">
      <div class="mask-canvas-wrap">
        <div class="mask-canvas" id="${gridId}" tabindex="0" role="grid"
             aria-label="Privatsphäre-Maske: ${cols} Spalten, ${rows} Zeilen. Pfeiltasten bewegen, Leertaste schaltet Zelle um."
             aria-describedby="${gridId}-help"></div>
        <p class="field-hint" id="${gridId}-help" style="margin-top:8px">
          Klicken oder ziehen, um Bereiche zu maskieren (rot = von der Bewegungserkennung ausgeschlossen).
          Tastatur: Pfeiltasten bewegen den Cursor, <span class="kbd">Leertaste</span> schaltet die Zelle um.
        </p>
      </div>
      <div class="mask-side">
        <div class="mask-toolbar">
          <button type="button" class="btn btn-sm" data-mask-action="clear">${icon('trash')}<span>Leeren</span></button>
          <button type="button" class="btn btn-sm" data-mask-action="invert">${icon('refresh')}<span>Invertieren</span></button>
        </div>
        <div class="flex-between text-xs muted">
          <span>Maskierte Zellen: <strong class="mask-count" data-mask-count>0</strong> / ${total}</span>
          <span class="mask-count">${cols} × ${rows}</span>
        </div>
        <div>
          <div class="field-label" style="margin-bottom:6px">Maskenvorschau</div>
          <div class="mask-preview" data-mask-preview>
            <img class="mask-preview-img" data-mask-preview-img alt="" hidden>
            <div class="mask-preview-overlay" data-mask-overlay aria-hidden="true"></div>
          </div>
          ${snapshotUrl ? '' : '<div class="field-hint" style="margin-top:6px">Kein Vorschaubild verfügbar – die Maske wird relativ zur Kameragröße gespeichert.</div>'}
        </div>
      </div>
    </div>`);

  const canvas = node.querySelector('.mask-canvas');
  const overlay = node.querySelector('[data-mask-overlay]');
  const countEl = node.querySelector('[data-mask-count]');
  const previewImg = node.querySelector('[data-mask-preview-img]');
  const previewRetry = snapshotUrl
    ? loadImageWithRetry(previewImg, snapshotUrl, {
      attempts: snapshotAttempts,
      baseDelayMs: 400,
      onLoad: () => { previewImg.hidden = false; },
      onError: () => { previewImg.hidden = true; },
    })
    : null;

  const cellButtons = [];
  const overlayCells = [];
  const gridFrag = document.createDocumentFragment();
  const overlayFrag = document.createDocumentFragment();
  for (let idx = 0; idx < total; idx += 1) {
    const row = Math.floor(idx / cols);
    const col = idx % cols;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'mask-cell';
    btn.dataset.idx = String(idx);
    btn.tabIndex = -1;
    btn.setAttribute('role', 'gridcell');
    btn.setAttribute('aria-label', `Zeile ${row + 1}, Spalte ${col + 1}`);
    btn.setAttribute('aria-selected', 'false');
    cellButtons.push(btn);
    gridFrag.appendChild(btn);
    const span = document.createElement('span');
    overlayCells.push(span);
    overlayFrag.appendChild(span);
  }
  canvas.appendChild(gridFrag);
  overlay.appendChild(overlayFrag);

  let cursor = { row: 0, col: 0 };
  let maskedCount = 0;
  // apply initial state
  for (const idx of normalized) {
    cellButtons[idx].classList.add('is-masked');
    cellButtons[idx].setAttribute('aria-selected', 'true');
    overlayCells[idx].classList.add('is-masked');
    maskedCount += 1;
  }

  const updateCount = () => {
    countEl.textContent = String(maskedCount);
  };
  updateCount();

  const emitChange = () => {
    if (typeof onChange === 'function') onChange(getCells());
  };

  function setCell(idx, masked, silent = false) {
    if (idx < 0 || idx >= total) return;
    const next = masked ? 1 : 0;
    if (cells[idx] === next) return;
    cells[idx] = next;
    maskedCount += masked ? 1 : -1;
    cellButtons[idx].classList.toggle('is-masked', masked);
    cellButtons[idx].setAttribute('aria-selected', String(masked));
    overlayCells[idx].classList.toggle('is-masked', masked);
    updateCount();
    if (!silent) emitChange();
  }

  function getCells() {
    const result = [];
    for (let idx = 0; idx < total; idx += 1) if (cells[idx]) result.push(idx);
    return result;
  }

  function setCells(nextCells) {
    for (let idx = 0; idx < total; idx += 1) {
      const shouldMask = Array.isArray(nextCells) && nextCells.includes(idx);
      if (Boolean(cells[idx]) !== shouldMask) setCell(idx, shouldMask, true);
    }
    emitChange();
  }

  function updateCursorView() {
    for (const btn of cellButtons) btn.classList.remove('is-cursor');
    const idx = cursor.row * cols + cursor.col;
    cellButtons[idx]?.classList.add('is-cursor');
  }

  // Pointer painting
  let paintMode = null;
  let pointerActive = false;

  const indexFromEvent = (event) => {
    const target = document.elementFromPoint(event.clientX, event.clientY);
    const cell = target instanceof Element ? target.closest('.mask-cell') : null;
    if (!cell || !canvas.contains(cell)) return null;
    return Number(cell.dataset.idx);
  };

  canvas.addEventListener('pointerdown', (event) => {
    if (event.button !== undefined && event.button !== 0 && event.pointerType === 'mouse') return;
    const idx = indexFromEvent(event);
    if (idx === null) return;
    event.preventDefault();
    canvas.focus({ preventScroll: true });
    pointerActive = true;
    paintMode = !cells[idx]; // paint when empty, erase when already masked
    try {
      canvas.setPointerCapture(event.pointerId);
    } catch {
      // pointer capture optional
    }
    setCell(idx, paintMode);
    cursor = { row: Math.floor(idx / cols), col: idx % cols };
    updateCursorView();
  });

  canvas.addEventListener('pointermove', (event) => {
    if (!pointerActive || paintMode === null) return;
    event.preventDefault();
    const idx = indexFromEvent(event);
    if (idx !== null) setCell(idx, paintMode);
  });

  const endPaint = (event) => {
    if (!pointerActive) return;
    pointerActive = false;
    paintMode = null;
    try {
      if (event?.pointerId !== undefined) canvas.releasePointerCapture(event.pointerId);
    } catch {
      // ignore
    }
  };
  canvas.addEventListener('pointerup', endPaint);
  canvas.addEventListener('pointercancel', endPaint);
  canvas.addEventListener('pointerleave', (event) => {
    if (event.pointerType === 'mouse' && pointerActive) endPaint(event);
  });

  // Keyboard navigation
  canvas.addEventListener('keydown', (event) => {
    const key = event.key;
    const maxRow = rows - 1;
    const maxCol = cols - 1;
    if (key === 'ArrowUp' || key === 'ArrowDown' || key === 'ArrowLeft' || key === 'ArrowRight') {
      event.preventDefault();
      if (key === 'ArrowUp') cursor.row = Math.max(0, cursor.row - 1);
      if (key === 'ArrowDown') cursor.row = Math.min(maxRow, cursor.row + 1);
      if (key === 'ArrowLeft') cursor.col = Math.max(0, cursor.col - 1);
      if (key === 'ArrowRight') cursor.col = Math.min(maxCol, cursor.col + 1);
      updateCursorView();
    } else if (key === ' ' || key === 'Enter') {
      event.preventDefault();
      const idx = cursor.row * cols + cursor.col;
      setCell(idx, !cells[idx]);
      updateCursorView();
    }
  });
  canvas.addEventListener('focus', updateCursorView);
  canvas.addEventListener('blur', () => {
    cellButtons.forEach((btn) => btn.classList.remove('is-cursor'));
  });

  node.addEventListener('click', (event) => {
    const target = event.target instanceof Element ? event.target.closest('[data-mask-action]') : null;
    if (!target) return;
    const action = target.dataset.maskAction;
    if (action === 'clear') {
      setCells([]);
    } else if (action === 'invert') {
      const inverted = [];
      for (let idx = 0; idx < total; idx += 1) if (!cells[idx]) inverted.push(idx);
      setCells(inverted);
    }
  });

  return {
    node,
    getCells,
    setCells,
    getCols: () => cols,
    getRows: () => rows,
    destroy() {
      previewRetry?.cancel();
    },
  };
}
