// Accessible modal dialogs built on native <dialog> (focus trap, Esc, backdrop).
import { el, esc } from './dom.js';
import { icon } from './icons.js';

/**
 * openDialog({ title, content, footer, size, icon, onClose, closeOnBackdrop })
 * Returns { dialog, body, footer, close(result), setTitle, setFooter, element }.
 */
export function openDialog(config = {}) {
  const {
    title = '',
    content = '',
    footer: footerContent = '',
    size = 'md',
    iconName = '',
    onClose = null,
    closeOnBackdrop = true,
    className = '',
    labelledBy = '',
  } = config;

  const titleId = labelledBy || `dialog-title-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
  const dialog = document.createElement('dialog');
  dialog.className = `app-dialog dialog-${size} ${className}`.trim();
  dialog.setAttribute('aria-labelledby', titleId);
  dialog.innerHTML = `
    <div class="dialog-header">
      <h2 class="dialog-title" id="${esc(titleId)}">
        ${iconName ? icon(iconName) : ''}
        <span class="dialog-title-text"></span>
      </h2>
      <button type="button" class="icon-button" data-dialog-close aria-label="Dialog schließen">${icon('x')}</button>
    </div>
    <div class="dialog-body"></div>
    <div class="dialog-footer" hidden></div>`;

  const body = dialog.querySelector('.dialog-body');
  const footer = dialog.querySelector('.dialog-footer');
  const titleText = dialog.querySelector('.dialog-title-text');
  titleText.textContent = title;

  if (typeof content === 'string') body.innerHTML = content;
  else if (content instanceof Node) body.appendChild(content);

  if (footerContent) {
    if (typeof footerContent === 'string') {
      footer.innerHTML = footerContent;
      footer.hidden = footer.innerHTML.trim() === '';
    } else if (footerContent instanceof Node) {
      footer.appendChild(footerContent);
      footer.hidden = false;
    }
  }

  let result;
  let closed = false;
  let previousFocus = document.activeElement;

  const cleanup = () => {
    if (closed) return;
    closed = true;
    try {
      onClose?.(result);
    } catch (err) {
      console.error('dialog onClose failed', err);
    }
    dialog.remove();
    if (previousFocus && typeof previousFocus.focus === 'function' && previousFocus.isConnected) {
      previousFocus.focus();
    }
  };

  dialog.addEventListener('close', cleanup);
  dialog.addEventListener('cancel', (event) => {
    // Esc pressed: allow native close (triggers 'close' event).
    event.stopPropagation();
  });
  dialog.addEventListener('mousedown', (event) => {
    if (closeOnBackdrop && event.target === dialog) {
      dialog.close('dismiss');
    }
  });
  dialog.addEventListener('click', (event) => {
    const target = event.target instanceof Element ? event.target.closest('[data-dialog-close]') : null;
    if (target) dialog.close('dismiss');
  });

  const controller = {
    dialog,
    body,
    footer,
    element: dialog,
    close(value) {
      result = value;
      if (dialog.open) dialog.close('programmatic');
      else cleanup();
    },
    setTitle(text) {
      titleText.textContent = text;
    },
    setFooter(html) {
      if (typeof html === 'string') {
        footer.innerHTML = html;
        footer.hidden = html.trim() === '';
      } else if (html instanceof Node) {
        footer.replaceChildren(html);
        footer.hidden = false;
      } else {
        footer.replaceChildren();
        footer.hidden = true;
      }
    },
    setBody(nodeOrHtml) {
      if (typeof nodeOrHtml === 'string') body.innerHTML = nodeOrHtml;
      else body.replaceChildren(nodeOrHtml);
    },
  };

  document.body.appendChild(dialog);
  dialog.addEventListener('close', () => {
    previousFocus = null;
  }, { once: true });

  if (typeof dialog.showModal === 'function') dialog.showModal();
  else dialog.setAttribute('open', '');

  // Focus first meaningful input or the close button.
  requestAnimationFrame(() => {
    const focusTarget = dialog.querySelector('[autofocus], input:not([type="hidden"]):not([disabled]), select:not([disabled]), textarea:not([disabled])')
      || dialog.querySelector('.dialog-footer .btn-primary')
      || dialog.querySelector('[data-dialog-close]');
    focusTarget?.focus?.();
  });

  return controller;
}

/**
 * Promise-based confirmation dialog.
 * Returns true when confirmed.
 */
export function confirmDialog({
  title = 'Bestätigen',
  message = '',
  html = '',
  confirmText = 'Bestätigen',
  cancelText = 'Abbrechen',
  danger = false,
  iconName = danger ? 'alertTriangle' : 'info',
  requireCheckbox = null,
} = {}) {
  return new Promise((resolve) => {
    let settled = false;
    const content = el(`
      <div class="stack-4">
        ${message ? `<p class="soft">${esc(message)}</p>` : ''}
        ${html}
        ${requireCheckbox ? `
          <label class="checkbox-row">
            <input type="checkbox" data-confirm-check>
            <span class="checkbox-text"><span class="checkbox-title">${esc(requireCheckbox)}</span></span>
          </label>` : ''}
      </div>`);
    const footer = el(`
      <div class="flex wrap" style="justify-content:flex-end;gap:8px">
        <button type="button" class="btn" data-cancel>${esc(cancelText)}</button>
        <button type="button" class="btn ${danger ? 'btn-danger-solid' : 'btn-primary'}" data-confirm>${esc(confirmText)}</button>
      </div>`);

    let dlg;
    const finish = (value) => {
      if (settled) return;
      settled = true;
      dlg?.close(value);
    };

    dlg = openDialog({
      title,
      iconName,
      size: 'sm',
      content,
      footer,
      onClose: (result) => resolve(result === 'confirm' || result === true),
    });

    const confirmBtn = footer.querySelector('[data-confirm]');
    const check = content.querySelector('[data-confirm-check]');
    if (check) {
      confirmBtn.disabled = true;
      check.addEventListener('change', () => {
        confirmBtn.disabled = !check.checked;
      });
    }
    footer.querySelector('[data-cancel]').addEventListener('click', () => finish('cancel'));
    confirmBtn.addEventListener('click', () => finish('confirm'));
    requestAnimationFrame(() => {
      if (check) check.focus();
      else footer.querySelector('[data-cancel]')?.focus();
    });
  });
}
