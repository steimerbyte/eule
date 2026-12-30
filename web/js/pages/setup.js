// First-run setup wizard (/setup): token + admin account.
import { el, esc, setBusy, fieldHtml } from '../dom.js';
import { icon } from '../icons.js';
import { completeSetup, refreshMe } from '../session.js';
import { toastSuccess } from '../toast.js';
import { ApiError } from '../api.js';

const TOKEN_PATH = '~/.local/share/camera-hub/setup-token';

function brandMark() {
  return `<span class="brand-mark" aria-hidden="true"><img src="/assets/eule-logo.svg" alt="" width="36" height="36"></span>`;
}

function setupCodeHtml(command, copyValue = command, copyLabel = 'Befehl kopieren') {
  return `
    <div class="setup-code">
      <div class="setup-code-scroll" title="Horizontal scrollen, um den vollständigen Befehl zu sehen" tabindex="0">
        <code>${esc(command)}</code>
        <span class="setup-code-fade" aria-hidden="true"></span>
      </div>
      <button type="button" class="btn btn-ghost btn-sm" data-copy="${esc(copyValue)}" aria-label="${esc(copyLabel)}">${icon('copy')}<span>Kopieren</span></button>
    </div>`;
}

function stepsHtml(current) {
  const steps = [
    { n: 1, label: 'Setup-Token' },
    { n: 2, label: 'Administrator-Konto' },
    { n: 3, label: 'Fertig' },
  ];
  return `
    <ol class="setup-steps" aria-label="Fortschritt der Ersteinrichtung">
      ${steps.map((step) => {
        const cls = step.n === current ? 'is-active' : step.n < current ? 'is-done' : '';
        return `<li class="setup-step ${cls}" ${step.n === current ? 'aria-current="step"' : ''}>
          <span class="setup-step-num">${step.n < current ? icon('check') : step.n}</span>
          <span class="step-label">${esc(step.label)}</span>
        </li>`;
      }).join('')}
    </ol>`;
}

export async function render(ctx = {}) {
  const node = el(`
    <div class="auth-shell">
      <div class="auth-card auth-card-wide">
        <div class="auth-head">
          ${brandMark()}
          <p class="auth-brand-kicker">Eule</p>
          <h1 class="auth-title">Ersteinrichtung</h1>
          <p class="auth-tagline">Selbstgehostete Kameraüberwachung mit Weitblick</p>
          <p class="auth-subtitle">Eule hat noch keine Zugangsdaten. Richte jetzt das Administrator-Konto mit dem einmaligen Setup-Token ein.</p>
        </div>
        <div id="setup-content"></div>
      </div>
      <div class="auth-footer">Eule · Selbstgehostete Kameraüberwachung mit Weitblick</div>
    </div>`);

  const content = node.querySelector('#setup-content');
  let step = 1;

  const goStep = (next) => {
    step = next;
    if (step === 1) renderStep1();
    else if (step === 2) renderStep2();
    else renderStep3();
  };

  function renderStep1() {
    content.innerHTML = `
      ${stepsHtml(1)}
      <div class="stack-4">
        <div class="alert alert-info">
          ${icon('info')}
          <div class="grow">
            <strong>Wo finde ich den Setup-Token?</strong><br>
            Der Token liegt auf dem Server in der Datei <code class="mono">${esc(TOKEN_PATH)}</code> (Dateimodus 0600) und wird beim ersten Start erzeugt. Es gibt keine Standard-Zugangsdaten.
          </div>
        </div>
        <div class="stack-2">
          <div class="field-label">Per SSH auslesen</div>
          ${setupCodeHtml(`ssh <benutzer>@<server> "cat ${TOKEN_PATH}"`, `cat ${TOKEN_PATH}`, 'cat-Befehl kopieren')}
          <div class="field-hint">Kopiert wird nur der <code class="mono">cat</code>-Befehl für die SSH-Sitzung auf dem Server.</div>
          <div class="field-hint">Auf dem Server selbst (z. B. lokal oder per Terminal):</div>
          ${setupCodeHtml(`cat ${TOKEN_PATH}`)}
          <div class="field-hint">Falls der Dienst als systemd-Unit läuft, kann der Token-Hinweis auch im Journal erscheinen:</div>
          ${setupCodeHtml('journalctl --user -u camera-hub | grep -i setup-token')}
        </div>
        <button type="button" class="btn btn-primary btn-block" id="setup-next">${icon('arrowRight')}<span>Weiter zum Konto</span></button>
      </div>`;
    content.querySelector('#setup-next').addEventListener('click', () => goStep(2));
  }

  function renderStep2() {
    content.innerHTML = `
      ${stepsHtml(2)}
      <form class="auth-form" id="setup-form" novalidate>
        <div class="alert alert-danger auth-error" id="setup-error" role="alert" hidden>
          ${icon('alertCircle')}<div class="grow" id="setup-error-text"></div>
        </div>
        ${fieldHtml({
          label: 'Setup-Token', name: 'token', type: 'password', required: true,
          autocomplete: 'off', placeholder: 'Token aus der Datei einfügen',
          hint: `Inhalt von ${TOKEN_PATH} (ohne Leerzeichen/Zeilenumbrüche).`,
        })}
        ${fieldHtml({
          label: 'Benutzername', name: 'username', type: 'text', required: true,
          autocomplete: 'username', placeholder: 'z. B. admin',
          hint: 'Wird für die Anmeldung als Administrator verwendet (mind. 2 Zeichen).',
        })}
        ${fieldHtml({
          label: 'Passwort', name: 'password', type: 'password', required: true,
          autocomplete: 'new-password', placeholder: 'Mindestens 8 Zeichen',
          hint: 'Mindestens 8 Zeichen. Verwende ein starkes, einzigartiges Passwort.',
        })}
        ${fieldHtml({
          label: 'Passwort bestätigen', name: 'password_confirm', type: 'password', required: true,
          autocomplete: 'new-password', placeholder: 'Passwort wiederholen',
        })}
        <div class="flex wrap" style="gap:8px">
          <button type="button" class="btn" id="setup-back">${icon('arrowLeft')}<span>Zurück</span></button>
          <button type="submit" class="btn btn-primary grow" id="setup-submit">${icon('check')}<span>Einrichtung abschließen</span></button>
        </div>
      </form>`;

    const form = content.querySelector('#setup-form');
    const errorBox = content.querySelector('#setup-error');
    const errorText = content.querySelector('#setup-error-text');
    const submitBtn = content.querySelector('#setup-submit');

    content.querySelector('#setup-back').addEventListener('click', () => goStep(1));

    const setError = (name, message) => {
      const field = form.querySelector(`[data-field="${name}"]`);
      if (!field) return;
      field.classList.toggle('has-error', Boolean(message));
      const errEl = field.querySelector('.field-error');
      if (errEl) errEl.textContent = message || '';
    };

    form.querySelectorAll('input').forEach((input) => {
      input.addEventListener('input', () => {
        setError(input.name, '');
        errorBox.hidden = true;
      });
    });

    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      errorBox.hidden = true;
      ['token', 'username', 'password', 'password_confirm'].forEach((name) => setError(name, ''));
      const token = form.elements.token.value.trim();
      const username = form.elements.username.value.trim();
      const password = form.elements.password.value;
      const confirm = form.elements.password_confirm.value;
      let firstInvalid = null;
      if (!token) {
        setError('token', 'Bitte den Setup-Token eingeben.');
        firstInvalid ||= form.elements.token;
      }
      if (!/^[A-Za-z0-9._-]{1,64}$/.test(username)) {
        setError('username', 'Benutzername: 1–64 Zeichen, nur Buchstaben, Ziffern, Punkt, Unterstrich und Bindestrich.');
        firstInvalid ||= form.elements.username;
      }
      if (password.length < 8 || password.length > 128) {
        setError('password', 'Passwort muss 8–128 Zeichen lang sein.');
        firstInvalid ||= form.elements.password;
      }
      if (confirm !== password) {
        setError('password_confirm', 'Passwörter stimmen nicht überein.');
        firstInvalid ||= form.elements.password_confirm;
      }
      if (firstInvalid) {
        firstInvalid.focus();
        return;
      }
      setBusy(submitBtn, true);
      try {
        await completeSetup({ token, username, password });
        // POST /setup returns MeResponse and sets the session cookie.
        await refreshMe().catch(() => {});
        toastSuccess('Einrichtung abgeschlossen. Du bist jetzt angemeldet.');
        goStep(3);
      } catch (err) {
        setBusy(submitBtn, false);
        const message = err instanceof ApiError && err.status === 403
          ? 'Der Setup-Token ist ungültig oder abgelaufen.'
          : err instanceof ApiError && err.status === 409
            ? 'Die Einrichtung wurde bereits abgeschlossen. Bitte melde dich an.'
            : err instanceof ApiError && err.status === 400
              ? (err.message || 'Ungültige Eingaben für die Einrichtung.')
              : err?.message || 'Einrichtung fehlgeschlagen.';
        errorText.textContent = message;
        errorBox.hidden = false;
        errorBox.classList.add('is-visible');
      }
    });

    requestAnimationFrame(() => form.elements.token.focus());
  }

  function renderStep3() {
    content.innerHTML = `
      ${stepsHtml(3)}
      <div class="stack-4" style="text-align:center">
        <div style="width:64px;height:64px;margin:0 auto;border-radius:20px;display:grid;place-items:center;background:var(--success-soft);border:1px solid rgba(125,211,168,.35);color:var(--success)">
          ${icon('checkCircle')}
        </div>
        <div>
          <h2 class="section-title">Einrichtung abgeschlossen</h2>
          <p class="muted text-sm" style="margin-top:6px">Das Administrator-Konto wurde angelegt und du bist angemeldet. Viel Spaß mit Eule!</p>
        </div>
        <button type="button" class="btn btn-primary btn-block" id="setup-finish">${icon('video')}<span>Zur Live-Ansicht</span></button>
      </div>`;
    content.querySelector('#setup-finish').addEventListener('click', () => ctx.navigate?.('/live', { replace: true }));
  }

  renderStep1();
  return { node };
}
