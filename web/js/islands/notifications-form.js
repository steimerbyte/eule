// Camera notifications form island: webhook, shell, e-mail, telegram with password-set handling & tests.
import { el, esc, uid, setBusy } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';
import { toastSuccess, toastError } from '../toast.js';

const SET_PLACEHOLDER = '•••••••• (gesetzt – leer lassen zum Behalten)';

export function createNotificationsForm({ cameraId, value = {}, enabled = true, onChange = null } = {}) {
  const v = value || {};
  const webhook = v.webhook || {};
  const shell = v.shell || {};
  const email = v.email || {};
  const telegram = v.telegram || {};
  const p = uid('nf');

  const inputId = (service, name) => `${p}-${service}-${name}`;
  const text = (id, name, label, val, opts = {}) => `
    <div class="field ${opts.span2 ? 'span-2' : ''}">
      <label class="field-label" for="${esc(id)}">${esc(label)}</label>
      <input class="input ${opts.mono ? 'mono' : ''}" id="${esc(id)}" type="${esc(opts.type || 'text')}" data-field="${esc(name)}"
        value="${opts.password ? '' : esc(val ?? '')}"
        placeholder="${esc(opts.password ? (opts.isSet ? SET_PLACEHOLDER : (opts.placeholder || '')) : (opts.placeholder || ''))}"
        ${opts.autocomplete ? `autocomplete="${esc(opts.autocomplete)}"` : ''}
        ${opts.min !== undefined ? `min="${esc(opts.min)}"` : ''} ${opts.max !== undefined ? `max="${esc(opts.max)}"` : ''}
        ${opts.step !== undefined ? `step="${esc(opts.step)}"` : ''}>
      ${opts.hint ? `<div class="field-hint">${esc(opts.hint)}</div>` : ''}
    </div>`;

  const textarea = (id, name, label, val, placeholder = '') => `
    <div class="field span-2">
      <label class="field-label" for="${esc(id)}">${esc(label)}</label>
      <textarea class="textarea mono" id="${esc(id)}" data-field="${esc(name)}" rows="4" placeholder="${esc(placeholder)}">${esc(val ?? '')}</textarea>
    </div>`;

  const select = (id, name, label, val, options, hint = '') => `
    <div class="field">
      <label class="field-label" for="${esc(id)}">${esc(label)}</label>
      <select class="select" id="${esc(id)}" data-field="${esc(name)}">
        ${options.map(([optVal, optLabel]) => `<option value="${esc(optVal)}" ${String(val) === String(optVal) ? 'selected' : ''}>${esc(optLabel)}</option>`).join('')}
      </select>
      ${hint ? `<div class="field-hint">${esc(hint)}</div>` : ''}
    </div>`;

  const check = (id, name, label, checked) => `
    <label class="checkbox-row">
      <input type="checkbox" id="${esc(id)}" data-field="${esc(name)}" ${checked ? 'checked' : ''}>
      <span class="checkbox-text"><span class="checkbox-title">${esc(label)}</span></span>
    </label>`;

  const cardHead = (service, title, iconName, isOn) => `
    <div class="notify-card-head">
      <div class="notify-card-title">${icon(iconName)}<span>${esc(title)}</span></div>
      <label class="switch">
        <input type="checkbox" data-field="enabled" data-toggle-service="${service}" ${isOn ? 'checked' : ''} aria-label="${esc(title)} aktivieren">
        <span class="switch-track" aria-hidden="true"></span>
        <span class="switch-label">Aktiv</span>
      </label>
    </div>`;

  const testRow = (service) => `
    <div class="notify-card-actions">
      <button type="button" class="btn btn-sm" data-test-service="${service}">${icon('beaker')}<span>Test senden</span></button>
      <span class="text-xs" data-test-result="${service}" role="status" aria-live="polite"></span>
    </div>`;

  const node = el(`
    <div class="stack-4" data-service-root>
      <section class="notify-card ${webhook.enabled ? '' : 'is-disabled'}" data-service="webhook" aria-label="Webhook-Benachrichtigung">
        ${cardHead('webhook', 'Webhook', 'link', Boolean(webhook.enabled))}
        <div class="notify-card-body">
          <div class="form-grid">
            ${text(inputId('webhook', 'url'), 'url', 'Webhook-URL', webhook.url, { type: 'url', span2: true, placeholder: 'https://example.local/hooks/camera', hint: 'Ziel-URL für HTTP-Anfragen bei Bewegungsereignissen.' })}
            ${select(inputId('webhook', 'method'), 'method', 'HTTP-Methode', webhook.method || 'POST', [['POST', 'POST'], ['PUT', 'PUT'], ['PATCH', 'PATCH'], ['GET', 'GET']])}
            ${select(inputId('webhook', 'body_type'), 'body_type', 'Body-Typ', webhook.body_type || 'json', [['json', 'JSON'], ['form', 'Form-URLencoded'], ['text', 'Text']])}
            ${textarea(inputId('webhook', 'body_template'), 'body_template', 'Body-Vorlage', webhook.body_template || '', '{"camera":"{camera}","event":"{event}","time":"{time}","picture":"{picture}","movie":"{movie}"}' )}
            ${check(inputId('webhook', 'verify_tls'), 'verify_tls', 'TLS-Zertifikat prüfen', webhook.verify_tls !== false)}
          </div>
          ${testRow('webhook')}
        </div>
      </section>

      <section class="notify-card ${shell.enabled ? '' : 'is-disabled'}" data-service="shell" aria-label="Shell-Benachrichtigung">
        ${cardHead('shell', 'Shell-Befehl', 'terminal', Boolean(shell.enabled))}
        <div class="notify-card-body">
          <div class="form-grid">
            ${text(inputId('shell', 'event_start'), 'event_start', 'Befehl bei Ereignis-Start', shell.event_start, { mono: true, span2: true, placeholder: '/usr/local/bin/on-motion-start.sh' })}
            ${text(inputId('shell', 'event_end'), 'event_end', 'Befehl bei Ereignis-Ende', shell.event_end, { mono: true, span2: true, placeholder: '/usr/local/bin/on-motion-end.sh' })}
            ${text(inputId('shell', 'picture_save'), 'picture_save', 'Befehl nach Bild-Speicherung', shell.picture_save, { mono: true, span2: true, placeholder: '/usr/local/bin/on-picture.sh' })}
            ${text(inputId('shell', 'movie_end'), 'movie_end', 'Befehl nach Video-Ende', shell.movie_end, { mono: true, span2: true, placeholder: '/usr/local/bin/on-movie.sh' })}
            <div class="field-hint span-2">Leer lassen, um den jeweiligen Befehl nicht auszuführen. Platzhalter wie <span class="mono">{camera}</span>, <span class="mono">{event}</span>, <span class="mono">{time}</span>, <span class="mono">{picture}</span> und <span class="mono">{movie}</span> werden ersetzt.</div>
          </div>
          ${testRow('shell')}
        </div>
      </section>

      <section class="notify-card ${email.enabled ? '' : 'is-disabled'}" data-service="email" aria-label="E-Mail-Benachrichtigung">
        ${cardHead('email', 'E-Mail', 'mail', Boolean(email.enabled))}
        <div class="notify-card-body">
          <div class="form-grid">
            ${text(inputId('email', 'smtp_host'), 'smtp_host', 'SMTP-Host', email.smtp_host, { placeholder: 'smtp.example.local' })}
            ${text(inputId('email', 'smtp_port'), 'smtp_port', 'SMTP-Port', email.smtp_port ?? 587, { type: 'number', min: 1, max: 65535, step: 1 })}
            ${select(inputId('email', 'tls'), 'tls', 'Verschlüsselung', email.tls || 'starttls', [['none', 'Keine'], ['starttls', 'STARTTLS'], ['ssl', 'SSL/TLS']])}
            ${text(inputId('email', 'username'), 'username', 'Benutzername', email.username, { autocomplete: 'off' })}
            ${text(inputId('email', 'password'), 'password', 'Passwort', '', { type: 'password', password: true, isSet: Boolean(email.password_set), autocomplete: 'new-password', hint: email.password_set ? 'Passwort gespeichert – leer lassen zum Behalten.' : '' })}
            ${text(inputId('email', 'from'), 'from', 'Absender', email.from, { type: 'email', placeholder: 'eule@example.local' })}
            ${text(inputId('email', 'to'), 'to', 'Empfänger', email.to, { placeholder: 'admin@example.local (kommagetrennt für mehrere)', hint: 'Eine oder mehrere E-Mail-Adressen, kommagetrennt.' })}
            ${text(inputId('email', 'subject'), 'subject', 'Betreff', email.subject ?? 'Motion detected: {camera}', { placeholder: 'Motion detected: {camera}', hint: 'Platzhalter: {camera}, {event}, {time}' })}
            ${check(inputId('email', 'attach_picture'), 'attach_picture', 'Bild anhängen', email.attach_picture !== false)}
            ${check(inputId('email', 'verify_tls'), 'verify_tls', 'TLS-Zertifikat prüfen', email.verify_tls !== false)}
          </div>
          ${testRow('email')}
        </div>
      </section>

      <section class="notify-card ${telegram.enabled ? '' : 'is-disabled'}" data-service="telegram" aria-label="Telegram-Benachrichtigung">
        ${cardHead('telegram', 'Telegram', 'send', Boolean(telegram.enabled))}
        <div class="notify-card-body">
          <div class="form-grid">
            ${text(inputId('telegram', 'bot_token'), 'bot_token', 'Bot-Token', '', { type: 'password', password: true, isSet: Boolean(telegram.bot_token_set), autocomplete: 'off', placeholder: '123456:ABC-DEF...', hint: telegram.bot_token_set ? 'Bot-Token gespeichert – leer lassen zum Behalten.' : '' })}
            ${text(inputId('telegram', 'chat_id'), 'chat_id', 'Chat-ID', telegram.chat_id, { placeholder: '-1001234567890' })}
            ${text(inputId('telegram', 'thread_id'), 'thread_id', 'Thread-ID (optional)', telegram.thread_id ?? '', { placeholder: 'nur Ziffern, z. B. 42', hint: 'Nur Ziffern oder leer lassen.' })}
            ${check(inputId('telegram', 'text_first'), 'text_first', 'Text vor Bild senden', telegram.text_first !== false)}
            ${check(inputId('telegram', 'send_movies'), 'send_movies', 'Videos senden', Boolean(telegram.send_movies))}
          </div>
          ${testRow('telegram')}
        </div>
      </section>
    </div>`);

  node.querySelectorAll('[data-toggle-service]').forEach((toggle) => {
    toggle.addEventListener('change', () => {
      const card = toggle.closest('.notify-card');
      card?.classList.toggle('is-disabled', !toggle.checked);
    });
  });

  if (typeof onChange === 'function') {
    node.addEventListener('input', () => onChange());
    node.addEventListener('change', () => onChange());
  }

  const serviceRoot = (service) => node.querySelector(`.notify-card[data-service="${service}"]`);
  const fieldEl = (service, name) => serviceRoot(service)?.querySelector(`[data-field="${name}"]`);
  const val = (service, name) => {
    const input = fieldEl(service, name);
    return input ? input.value : '';
  };
  const bool = (service, name) => {
    const input = fieldEl(service, name);
    return input ? input.checked : false;
  };

  function getServiceConfig(service) {
    if (service === 'webhook') {
      return {
        enabled: bool('webhook', 'enabled'),
        url: val('webhook', 'url').trim(),
        method: val('webhook', 'method') || 'POST',
        body_type: val('webhook', 'body_type') || 'json',
        body_template: val('webhook', 'body_template'),
        verify_tls: bool('webhook', 'verify_tls'),
      };
    }
    if (service === 'shell') {
      return {
        enabled: bool('shell', 'enabled'),
        event_start: val('shell', 'event_start'),
        event_end: val('shell', 'event_end'),
        picture_save: val('shell', 'picture_save'),
        movie_end: val('shell', 'movie_end'),
      };
    }
    if (service === 'email') {
      const config = {
        enabled: bool('email', 'enabled'),
        smtp_host: val('email', 'smtp_host').trim(),
        smtp_port: Number(val('email', 'smtp_port')) || 587,
        tls: val('email', 'tls') || 'starttls',
        username: val('email', 'username'),
        verify_tls: bool('email', 'verify_tls'),
        from: val('email', 'from').trim(),
        to: val('email', 'to').trim(),
        subject: val('email', 'subject'),
        attach_picture: bool('email', 'attach_picture'),
      };
      config.password = val('email', 'password');
      return config;
    }
    if (service === 'telegram') {
      const config = {
        enabled: bool('telegram', 'enabled'),
        bot_token: val('telegram', 'bot_token'),
        chat_id: val('telegram', 'chat_id').trim(),
        thread_id: val('telegram', 'thread_id').trim(),
        text_first: bool('telegram', 'text_first'),
        send_movies: bool('telegram', 'send_movies'),
      };
      return config;
    }
    return {};
  }

  function getValue() {
    return {
      webhook: getServiceConfig('webhook'),
      shell: getServiceConfig('shell'),
      email: getServiceConfig('email'),
      telegram: getServiceConfig('telegram'),
    };
  }

  node.addEventListener('click', async (event) => {
    const btn = event.target instanceof Element ? event.target.closest('[data-test-service]') : null;
    if (!btn) return;
    const service = btn.dataset.testService;
    const resultEl = node.querySelector(`[data-test-result="${service}"]`);
    setBusy(btn, true);
    if (resultEl) {
      resultEl.textContent = 'Test läuft …';
      resultEl.style.color = 'var(--muted)';
    }
    try {
      const config = getServiceConfig(service);
      const result = await api(`/cameras/${encodeURIComponent(cameraId)}/notifications/test`, {
        method: 'POST',
        body: { service, config },
        timeout: 30000,
      });
      const message = result?.message || (result?.ok === false ? 'Test fehlgeschlagen.' : 'Test erfolgreich versendet.');
      if (resultEl) {
        resultEl.textContent = message;
        resultEl.style.color = result?.ok === false ? 'var(--danger)' : 'var(--success)';
      }
      if (result?.ok === false) toastError(message);
      else toastSuccess(message);
    } catch (err) {
      const message = err?.message || 'Test fehlgeschlagen.';
      if (resultEl) {
        resultEl.textContent = message;
        resultEl.style.color = 'var(--danger)';
      }
      toastError(message);
    } finally {
      setBusy(btn, false);
    }
  });

  return { node, getValue, getServiceConfig };
}
