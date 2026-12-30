// Login page (/login) — standalone auth card.
import { el, esc, setBusy, fieldHtml } from '../dom.js';
import { icon } from '../icons.js';
import { login } from '../session.js';
import { ApiError } from '../api.js';

function brandMark() {
  return `<span class="brand-mark" aria-hidden="true"><img src="/assets/eule-logo.svg" alt="" width="36" height="36"></span>`;
}

export function renderFatal(message) {
  return el(`
    <div class="auth-shell">
      <div class="auth-card auth-card-wide">
        <div class="auth-head">
          ${brandMark()}
          <h1 class="auth-title">Seite konnte nicht geladen werden</h1>
          <p class="auth-subtitle">${esc(message || 'Unbekannter Fehler')}</p>
        </div>
        <a class="btn btn-primary btn-block" href="/login">${icon('refresh')}<span>Zur Anmeldung</span></a>
      </div>
    </div>`);
}

export async function render(ctx = {}) {
  const node = el(`
    <div class="auth-shell">
      <div class="auth-card">
        <div class="auth-head">
          ${brandMark()}
          <h1 class="auth-title auth-title-brand">Eule</h1>
          <p class="auth-tagline">Selbstgehostete Kameraüberwachung mit Weitblick</p>
          <p class="auth-subtitle">Melde dich an, um Live-Bilder, Aufnahmen und Automationen zu verwalten.</p>
        </div>
        <form class="auth-form" id="login-form" novalidate>
          <div class="alert alert-danger auth-error" id="login-error" role="alert" hidden>
            ${icon('alertCircle')}<div class="grow" id="login-error-text"></div>
          </div>
          ${fieldHtml({ label: 'Benutzername', name: 'username', type: 'text', required: true, autocomplete: 'username', placeholder: 'z. B. admin' })}
          <div class="field" data-field="password">
            <label class="field-label" for="login-password">Passwort <span class="req" aria-hidden="true">*</span></label>
            <div class="input-affix">
              <input class="input" id="login-password" type="password" name="password" autocomplete="current-password" placeholder="Passwort eingeben" required>
              <button type="button" class="btn btn-ghost btn-icon" id="toggle-password" aria-label="Passwort anzeigen" aria-pressed="false">${icon('eye')}</button>
            </div>
            <div class="field-error" aria-live="polite"></div>
          </div>
          <button type="submit" class="btn btn-primary btn-block" id="login-submit">${icon('logOut')}<span>Anmelden</span></button>
        </form>
        <p class="auth-aside">Geschützter Zugriff · Keine Standard-Zugangsdaten</p>
      </div>
      <div class="auth-footer">Eule · Selbstgehostete Kameraüberwachung mit Weitblick</div>
    </div>`);

  const form = node.querySelector('#login-form');
  const errorBox = node.querySelector('#login-error');
  const errorText = node.querySelector('#login-error-text');
  const submitBtn = node.querySelector('#login-submit');
  const usernameInput = form.elements.username;
  const passwordInput = form.elements.password;
  const toggleBtn = node.querySelector('#toggle-password');

  const showError = (message) => {
    errorText.textContent = message;
    errorBox.hidden = false;
    errorBox.classList.add('is-visible');
  };
  const hideError = () => {
    errorBox.hidden = true;
    errorBox.classList.remove('is-visible');
  };

  toggleBtn.addEventListener('click', () => {
    const show = passwordInput.type === 'password';
    passwordInput.type = show ? 'text' : 'password';
    toggleBtn.innerHTML = icon(show ? 'eyeOff' : 'eye');
    toggleBtn.setAttribute('aria-label', show ? 'Passwort verbergen' : 'Passwort anzeigen');
    toggleBtn.setAttribute('aria-pressed', String(show));
  });

  [usernameInput, passwordInput].forEach((input) => input.addEventListener('input', hideError));

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    hideError();
    const username = usernameInput.value.trim();
    const password = passwordInput.value;
    let invalid = false;
    const userField = usernameInput.closest('.field');
    const passField = passwordInput.closest('.field');
    userField.classList.remove('has-error');
    passField.classList.remove('has-error');
    userField.querySelector('.field-error').textContent = '';
    passField.querySelector('.field-error').textContent = '';
    if (!username) {
      userField.classList.add('has-error');
      userField.querySelector('.field-error').textContent = 'Bitte Benutzername eingeben.';
      invalid = true;
    }
    if (!password) {
      passField.classList.add('has-error');
      passField.querySelector('.field-error').textContent = 'Bitte Passwort eingeben.';
      invalid = true;
    }
    if (invalid) {
      (username ? passwordInput : usernameInput).focus();
      return;
    }
    setBusy(submitBtn, true);
    try {
      await login(username, password);
      ctx.navigate?.('/live', { replace: true });
    } catch (err) {
      setBusy(submitBtn, false);
      if (err instanceof ApiError && err.status === 401) {
        showError('Benutzername oder Passwort ist falsch.');
      } else if (err instanceof ApiError && err.status === 409) {
        ctx.navigate?.('/setup', { replace: true });
        return;
      } else if (err instanceof ApiError && err.status === 429) {
        showError('Zu viele Anmeldeversuche. Bitte kurz warten und erneut versuchen.');
      } else {
        showError(err?.message || 'Anmeldung fehlgeschlagen.');
      }
      passwordInput.select();
    }
  });

  requestAnimationFrame(() => usernameInput.focus());
  return { node };
}
