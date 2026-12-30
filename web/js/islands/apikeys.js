// API key management island for the system page (contract: name/key, ch_ prefix, shown once).
import { el, esc, setBusy } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';
import { toastError, toastSuccess } from '../toast.js';
import { confirmDialog } from '../dialog.js';
import { fmtDateTime } from '../format.js';

function listFromResponse(data) {
  if (Array.isArray(data)) return data;
  if (Array.isArray(data?.api_keys)) return data.api_keys;
  if (Array.isArray(data?.keys)) return data.keys;
  return [];
}

export function createApiKeysPanel() {
  const node = el(`
    <div class="stack-4">
      <form class="apikey-create" data-key-form novalidate>
        <div class="field">
          <label class="field-label" for="new-key-name">Name</label>
          <input class="input" id="new-key-name" name="name" type="text" placeholder="z. B. home-assistant" maxlength="100" required autocomplete="off">
        </div>
        <button type="submit" class="btn btn-primary" data-key-submit>${icon('plus')}<span>API-Schlüssel erstellen</span></button>
      </form>
      <div data-key-new></div>
      <div class="apikey-list" data-key-list>
        <div class="skeleton skeleton-line" style="width:60%"></div>
        <div class="skeleton skeleton-line" style="width:40%"></div>
      </div>
    </div>`);

  const form = node.querySelector('[data-key-form]');
  const submitBtn = node.querySelector('[data-key-submit]');
  const newWrap = node.querySelector('[data-key-new]');
  const listEl = node.querySelector('[data-key-list]');

  function renderList(keys) {
    if (!keys.length) {
      listEl.innerHTML = `
        <div class="empty-state" style="padding:24px 16px">
          <div class="empty-icon">${icon('key')}</div>
          <div class="empty-title" style="font-size:var(--text-md)">Keine API-Schlüssel</div>
          <div class="empty-text">Erstelle einen Schlüssel für Skripte oder Home-Automation (Header <span class="mono">Authorization: Bearer ch_…</span>).</div>
        </div>`;
      return;
    }
    listEl.innerHTML = keys.map((key) => `
      <div class="apikey-row" data-key-id="${esc(key.id ?? '')}">
        <div class="stack-2" style="gap:2px;min-width:0">
          <span class="apikey-label truncate">${esc(key.name || 'Ohne Namen')}</span>
          <span class="text-xs muted">Erstellt am ${esc(fmtDateTime(key.created_at))}${key.last_used_at ? ` · Zuletzt genutzt: ${esc(fmtDateTime(key.last_used_at))}` : ' · Noch nicht genutzt'}</span>
        </div>
        <button type="button" class="btn btn-sm btn-danger" data-key-delete="${esc(key.id ?? '')}" aria-label="Schlüssel ${esc(key.name || '')} löschen">${icon('trash')}<span>Löschen</span></button>
      </div>`).join('');
  }

  async function load() {
    try {
      const data = await api('/apikeys');
      renderList(listFromResponse(data));
    } catch (err) {
      listEl.innerHTML = `<div class="alert alert-danger">${icon('alertCircle')}<div>${esc(err?.message || 'API-Schlüssel konnten nicht geladen werden.')}</div></div>`;
    }
  }

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    const name = form.elements.name.value.trim();
    if (!name) {
      form.elements.name.focus();
      toastError('Bitte einen Namen eingeben.');
      return;
    }
    setBusy(submitBtn, true);
    try {
      const created = await api('/apikeys', { method: 'POST', body: { name } });
      const keyValue = created?.key || '';
      if (!keyValue) throw new Error('Kein Schlüssel in der Antwort erhalten.');
      form.reset();
      newWrap.innerHTML = `
        <div class="apikey-new" role="status">
          <div class="flex"><span class="status-dot online"></span><strong>Neuer API-Schlüssel: ${esc(created?.name || name)}</strong></div>
          <div class="alert alert-warning" style="padding:8px 10px">${icon('alertTriangle')}<div>Dieser Schlüssel wird <strong>nur einmal</strong> angezeigt. Jetzt kopieren und sicher speichern.</div></div>
          <div class="copy-row" data-copy-root>
            <input class="input" type="text" readonly value="${esc(keyValue)}" data-copy-value aria-label="API-Schlüssel">
            <button type="button" class="btn btn-primary" data-copy="${esc(keyValue)}">${icon('copy')}<span>Kopieren</span></button>
          </div>
          <div class="flex wrap">
            <button type="button" class="btn btn-sm btn-ghost" data-key-new-close>Ausblenden</button>
          </div>
        </div>`;
      newWrap.querySelector('[data-key-new-close]')?.addEventListener('click', () => { newWrap.innerHTML = ''; });
      toastSuccess('API-Schlüssel erstellt – bitte jetzt kopieren.');
      await load();
    } catch (err) {
      toastError(err?.message || 'API-Schlüssel konnte nicht erstellt werden.');
    } finally {
      setBusy(submitBtn, false);
    }
  });

  listEl.addEventListener('click', async (event) => {
    const btn = event.target instanceof Element ? event.target.closest('[data-key-delete]') : null;
    if (!btn) return;
    const id = btn.dataset.keyDelete;
    const confirmed = await confirmDialog({
      title: 'API-Schlüssel löschen?',
      message: 'Anwendungen mit diesem Schlüssel verlieren sofort den Zugriff. Dies kann nicht rückgängig gemacht werden.',
      confirmText: 'Schlüssel löschen',
      danger: true,
    });
    if (!confirmed) return;
    setBusy(btn, true);
    try {
      await api(`/apikeys/${encodeURIComponent(id)}`, { method: 'DELETE' });
      toastSuccess('API-Schlüssel gelöscht.');
      await load();
    } catch (err) {
      setBusy(btn, false);
      toastError(err?.message || 'Löschen fehlgeschlagen.');
    }
  });

  load();

  return { node, reload: load };
}
