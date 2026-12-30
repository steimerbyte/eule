// Weekly schedule editor: 7 days x time ranges with presets and overnight handling.
import { el, esc } from '../dom.js';
import { icon } from '../icons.js';

export const DAY_KEYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
export const DAY_LABELS = {
  mon: 'Montag', tue: 'Dienstag', wed: 'Mittwoch', thu: 'Donnerstag',
  fri: 'Freitag', sat: 'Samstag', sun: 'Sonntag',
};

function cloneDays(source) {
  const out = {};
  for (const key of DAY_KEYS) {
    const ranges = Array.isArray(source?.[key]) ? source[key] : [];
    out[key] = ranges
      .filter((range) => Array.isArray(range) && range.length >= 2)
      .map(([start, end]) => [String(start || '00:00').slice(0, 5), String(end || '23:59').slice(0, 5)]);
  }
  return out;
}

export function normalizeScheduleDays(days) {
  const out = {};
  for (const key of DAY_KEYS) {
    const result = [];
    const ranges = Array.isArray(days?.[key]) ? days[key] : [];
    for (const range of ranges) {
      const start = String(range?.[0] || '').trim().slice(0, 5);
      const end = String(range?.[1] || '').trim().slice(0, 5);
      if (!start || !end) continue;
      // start > end is an overnight range into the next day (kept as-is per contract).
      result.push([start, end]);
    }
    out[key] = result.slice(0, 16);
  }
  return out;
}

export function createScheduleEditor({ days = {}, onChange = null } = {}) {
  const state = cloneDays(days);
  const node = el(`
    <div class="schedule-editor">
      <div class="schedule-presets" role="group" aria-label="Zeitplan-Vorlagen">
        <span class="toolbar-label">Vorlagen:</span>
        <button type="button" class="btn btn-sm" data-preset="always">Immer (24/7)</button>
        <button type="button" class="btn btn-sm" data-preset="workdays">Werktags 08–18</button>
        <button type="button" class="btn btn-sm" data-preset="nights">Nächte 22–06</button>
        <button type="button" class="btn btn-sm" data-preset="clear">${icon('trash')}<span>Leeren</span></button>
      </div>
      <div class="schedule-grid" data-schedule-grid></div>
      <div class="field-hint">
        Hinweis: Beginnt die Endzeit vor der Startzeit (z. B. 22:00 bis 06:00), gilt der Zeitraum über Mitternacht bis zum Folgetag.
        Pro Tag sind bis zu 16 Zeiträume möglich. Bei Modus „Außerhalb“ ist die Bewegungserkennung außerhalb der Zeiträume aktiv.
      </div>
    </div>`);

  const grid = node.querySelector('[data-schedule-grid]');

  const emitChange = () => {
    if (typeof onChange === 'function') onChange();
  };

  function renderDay(key) {
    const ranges = state[key];
    const rangesHtml = ranges.length
      ? ranges.map(([start, end], index) => `
          <div class="schedule-range" data-range-index="${index}">
            <input type="time" class="input input-sm" data-day="${key}" data-index="${index}" data-bound="start"
                   value="${esc(start)}" aria-label="${DAY_LABELS[key]} Beginn Zeitraum ${index + 1}">
            <span class="range-sep" aria-hidden="true">–</span>
            <input type="time" class="input input-sm" data-day="${key}" data-index="${index}" data-bound="end"
                   value="${esc(end)}" aria-label="${DAY_LABELS[key]} Ende Zeitraum ${index + 1}">
            <button type="button" class="btn btn-sm btn-icon btn-ghost" data-remove-range="${key}" data-index="${index}"
                    aria-label="Zeitraum ${index + 1} am ${DAY_LABELS[key]} entfernen" title="Zeitraum entfernen">${icon('trash')}</button>
          </div>`).join('')
      : '<div class="schedule-empty">Keine Zeiträume – an diesem Tag nicht aktiv.</div>';
    return `
      <div class="schedule-day" data-day-row="${key}">
        <div class="schedule-day-name">${DAY_LABELS[key]}</div>
        <div class="schedule-ranges">
          ${rangesHtml}
          <button type="button" class="btn btn-sm schedule-add" data-add-range="${key}">${icon('plus')}<span>Zeitraum</span></button>
        </div>
      </div>`;
  }

  function renderGrid() {
    grid.innerHTML = DAY_KEYS.map(renderDay).join('');
  }

  function updateStateFromInput(input) {
    const key = input.dataset.day;
    const index = Number(input.dataset.index);
    const bound = input.dataset.bound;
    if (!state[key] || !state[key][index]) return;
    state[key][index][bound === 'start' ? 0 : 1] = input.value || (bound === 'start' ? '00:00' : '23:59');
  }

  node.addEventListener('input', (event) => {
    const input = event.target instanceof Element ? event.target.closest('input[type="time"]') : null;
    if (!input) return;
    updateStateFromInput(input);
    emitChange();
  });

  node.addEventListener('change', (event) => {
    const input = event.target instanceof Element ? event.target.closest('input[type="time"]') : null;
    if (!input) return;
    updateStateFromInput(input);
    emitChange();
  });

  node.addEventListener('click', (event) => {
    const presetBtn = event.target instanceof Element ? event.target.closest('[data-preset]') : null;
    if (presetBtn) {
      const preset = presetBtn.dataset.preset;
      if (preset === 'always') {
        for (const key of DAY_KEYS) state[key] = [['00:00', '23:59']];
      } else if (preset === 'workdays') {
        for (const key of DAY_KEYS) state[key] = ['sat', 'sun'].includes(key) ? [] : [['08:00', '18:00']];
      } else if (preset === 'nights') {
        for (const key of DAY_KEYS) state[key] = [['22:00', '06:00']];
      } else if (preset === 'clear') {
        for (const key of DAY_KEYS) state[key] = [];
      }
      renderGrid();
      emitChange();
      return;
    }
    const addBtn = event.target instanceof Element ? event.target.closest('[data-add-range]') : null;
    if (addBtn) {
      const key = addBtn.dataset.addRange;
      if (state[key]) {
        if (state[key].length >= 16) return;
        state[key].push(['08:00', '18:00']);
        renderGrid();
        emitChange();
        const inputs = grid.querySelectorAll(`input[data-day="${key}"]`);
        inputs[inputs.length - 2]?.focus();
      }
      return;
    }
    const removeBtn = event.target instanceof Element ? event.target.closest('[data-remove-range]') : null;
    if (removeBtn) {
      const key = removeBtn.dataset.removeRange;
      const index = Number(removeBtn.dataset.index);
      if (state[key]) {
        state[key].splice(index, 1);
        renderGrid();
        emitChange();
      }
    }
  });

  renderGrid();

  return {
    node,
    getDays: () => normalizeScheduleDays(state),
    getRawDays: () => cloneDays(state),
    setDays(nextDays) {
      const cloned = cloneDays(nextDays);
      for (const key of DAY_KEYS) state[key] = cloned[key];
      renderGrid();
      emitChange();
    },
  };
}
