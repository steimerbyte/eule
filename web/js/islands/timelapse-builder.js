// Timelapse builder island: date (required) + fps -> POST media/timelapse -> play/download.
// Contract: POST /api/v1/cameras/{id}/media/timelapse {"date":"YYYY-MM-DD","fps":15}
import { el, esc, setBusy, uid } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';
import { fmtBytes, localDateStr } from '../format.js';
import { toastSuccess } from '../toast.js';

export function createTimelapseBuilder({ cameraId, defaultFps = 15 } = {}) {
  const idPrefix = uid('tl');
  const fpsDefault = Number(defaultFps) >= 1 && Number(defaultFps) <= 60 ? Number(defaultFps) : 15;
  const node = el(`
    <form class="stack-4" id="${idPrefix}-form" novalidate>
      <div class="alert alert-info">
        ${icon('info')}
        <div class="grow">Erstellt aus den Standbildern eines Tages ein Video. Der Download-Link ist nach Erstellung 1 Stunde gültig.</div>
      </div>
      <div class="form-grid">
        <div class="field">
          <label class="field-label" for="${idPrefix}-date">Datum <span class="req" aria-hidden="true">*</span></label>
          <input class="input" type="date" id="${idPrefix}-date" name="date" required>
          <div class="field-hint">Tag, dessen Standbilder verwendet werden (YYYY-MM-DD).</div>
          <div class="field-error" aria-live="polite"></div>
        </div>
        <div class="field">
          <label class="field-label" for="${idPrefix}-fps">Bilder pro Sekunde (FPS)</label>
          <input class="input" type="number" id="${idPrefix}-fps" name="fps" min="1" max="60" step="1" value="${fpsDefault}">
          <div class="field-hint">1–60; Standard entspricht der Kamera-Timelapse-Einstellung (${fpsDefault}).</div>
        </div>
      </div>
      <div class="field-error" data-tl-error role="alert"></div>
      <div class="flex wrap">
        <button type="submit" class="btn btn-primary" data-tl-submit>${icon('film')}<span>Timelapse erstellen</span></button>
        <button type="button" class="btn btn-ghost" data-tl-today>${icon('calendar')}<span>Heute einsetzen</span></button>
      </div>
      <div data-tl-result></div>
    </form>`);

  const form = node.matches('form') ? node : node.querySelector('form');
  const dateInput = form.elements.date;
  const errorEl = node.querySelector('[data-tl-error]');
  const submitBtn = node.querySelector('[data-tl-submit]');
  const resultEl = node.querySelector('[data-tl-result]');
  dateInput.value = localDateStr();

  node.querySelector('[data-tl-today]').addEventListener('click', () => {
    dateInput.value = localDateStr();
  });

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    errorEl.textContent = '';
    const dateField = dateInput.closest('.field');
    dateField.classList.remove('has-error');
    dateField.querySelector('.field-error').textContent = '';
    const date = dateInput.value;
    const fpsRaw = form.elements.fps.value.trim();
    const fps = fpsRaw === '' ? undefined : Number(fpsRaw);
    if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) {
      dateField.classList.add('has-error');
      dateField.querySelector('.field-error').textContent = 'Bitte ein gültiges Datum auswählen.';
      dateInput.focus();
      return;
    }
    if (fps !== undefined && (!Number.isInteger(fps) || fps < 1 || fps > 60)) {
      errorEl.textContent = 'FPS muss eine ganze Zahl zwischen 1 und 60 sein.';
      form.elements.fps.focus();
      return;
    }
    const payload = { date };
    if (fps !== undefined) payload.fps = fps;
    setBusy(submitBtn, true);
    resultEl.innerHTML = '';
    try {
      const result = await api(`/cameras/${encodeURIComponent(cameraId)}/media/timelapse`, {
        method: 'POST',
        body: payload,
        // Server limitiert über system.timelapse_timeout_seconds (Standard 600 s, max. 3600 s);
        // kein früher Client-Abbruch während der Videoerzeugung.
        timeout: 0,
      });
      const url = result?.url || '';
      const size = result?.size_bytes ? fmtBytes(result.size_bytes) : '';
      resultEl.innerHTML = `
        <div class="timelapse-result" role="status">
          <div class="flex-between">
            <div class="flex"><span class="status-dot online"></span><strong>${esc(result?.name || 'Timelapse')}</strong></div>
            <span class="text-xs muted">${esc(size)}</span>
          </div>
          ${url ? `<video controls preload="metadata" playsinline src="${esc(url)}"></video>` : '<div class="text-sm muted">Video erstellt, aber keine URL zurückgegeben.</div>'}
          <div class="flex wrap" style="gap:8px">
            ${url ? `<a class="btn btn-sm" href="${esc(url)}" download data-native>${icon('download')}<span>Herunterladen</span></a>` : ''}
            <button type="button" class="btn btn-sm btn-ghost" data-tl-clear>${icon('x')}<span>Ausblenden</span></button>
          </div>
          <div class="text-xs muted">Der Link ist 1 Stunde gültig. Zum Abspielen wird der Stream inline geladen; bei Problemen hilft der Download.</div>
        </div>`;
      resultEl.querySelector('[data-tl-clear]')?.addEventListener('click', () => { resultEl.innerHTML = ''; });
      toastSuccess('Timelapse wurde erstellt.');
    } catch (err) {
      errorEl.textContent = err?.message || 'Timelapse konnte nicht erstellt werden.';
    } finally {
      setBusy(submitBtn, false);
    }
  });

  return { node };
}
