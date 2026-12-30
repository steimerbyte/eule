// Toast notifications (aria-live region in index.html).
import { el, esc } from './dom.js';
import { icon } from './icons.js';

const ICONS = {
  success: 'checkCircle',
  error: 'alertCircle',
  warning: 'alertTriangle',
  info: 'info',
};

function region() {
  let node = document.getElementById('toast-region');
  if (!node) {
    node = el('<div id="toast-region" class="toast-region" role="status" aria-live="polite" aria-atomic="false"></div>');
    document.body.appendChild(node);
  }
  return node;
}

export function dismissToast(node) {
  if (!node || !node.isConnected) return;
  node.classList.add('leaving');
  const remove = () => node.remove();
  node.addEventListener('animationend', remove, { once: true });
  setTimeout(remove, 260);
}

export function toast(message, type = 'info', options = {}) {
  const { duration = type === 'error' ? 6500 : 4000, action = null } = options;
  const node = el(`
    <div class="toast toast-${esc(type)}" role="${type === 'error' ? 'alert' : 'status'}">
      ${icon(ICONS[type] || 'info')}
      <div class="grow">${esc(message)}</div>
      <button type="button" class="toast-close" aria-label="Benachrichtigung schließen">${icon('x')}</button>
    </div>`);
  node.querySelector('.toast-close').addEventListener('click', () => dismissToast(node));
  if (action && typeof action === 'object' && action.label) {
    const btn = el(`<button type="button" class="link-button">${esc(action.label)}</button>`);
    btn.addEventListener('click', () => {
      try {
        action.onClick?.();
      } finally {
        dismissToast(node);
      }
    });
    node.querySelector('.grow').appendChild(btn);
  }
  region().appendChild(node);
  if (duration > 0) setTimeout(() => dismissToast(node), duration);
  return node;
}

export const toastSuccess = (message, options) => toast(message, 'success', options);
export const toastError = (message, options) => toast(message, 'error', options);
export const toastWarning = (message, options) => toast(message, 'warning', options);
export const toastInfo = (message, options) => toast(message, 'info', options);
