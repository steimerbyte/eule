// Tiny DOM helpers: safe HTML escaping, element creation, delegation.
import { icon } from './icons.js';

const ESCAPE_MAP = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;',
  '"': '&quot;',
  "'": '&#39;',
};

export function esc(value) {
  if (value === null || value === undefined) return '';
  return String(value).replace(/[&<>"']/g, (ch) => ESCAPE_MAP[ch]);
}

export function attr(name, value) {
  if (value === false || value === null || value === undefined) return '';
  if (value === true) return ` ${name}`;
  return ` ${name}="${esc(value)}"`;
}

/** Create a DOM element from trusted HTML template. */
export function el(html) {
  const template = document.createElement('template');
  template.innerHTML = html.trim();
  return template.content.firstElementChild;
}

export function frag(html) {
  const template = document.createElement('template');
  template.innerHTML = html;
  return template.content;
}

export function qs(selector, root = document) {
  return root.querySelector(selector);
}

export function qsa(selector, root = document) {
  return Array.from(root.querySelectorAll(selector));
}

/** Event delegation: root.addEventListener(type, handler) when target matches selector. */
export function delegate(root, type, selector, handler, options) {
  const listener = (event) => {
    const target = event.target instanceof Element ? event.target.closest(selector) : null;
    if (target && root.contains(target)) {
      handler(event, target);
    }
  };
  root.addEventListener(type, listener, options);
  return () => root.removeEventListener(type, listener, options);
}

export function on(root, type, selector, handler, options) {
  return delegate(root, type, selector, handler, options);
}

export function setBusy(button, busy) {
  if (!button) return;
  button.classList.toggle('is-loading', Boolean(busy));
  button.disabled = Boolean(busy);
  if (busy) button.setAttribute('aria-busy', 'true');
  else button.removeAttribute('aria-busy');
}

export function clear(node) {
  while (node && node.firstChild) node.removeChild(node.firstChild);
}

export function mount(node, content) {
  if (typeof content === 'string') node.innerHTML = content;
  else {
    clear(node);
    if (content) node.appendChild(content);
  }
  return node;
}

let seq = 0;
export function uid(prefix = 'id') {
  seq += 1;
  return `${prefix}-${seq}-${Math.random().toString(36).slice(2, 7)}`;
}

export function checkboxHtml({ name, label, hint = '', checked = false, disabled = false, value = 'true' }) {
  return `
    <label class="checkbox-row">
      <input type="checkbox" name="${esc(name)}" value="${esc(value)}" ${checked ? 'checked' : ''} ${disabled ? 'disabled' : ''}>
      <span class="checkbox-text">
        <span class="checkbox-title">${esc(label)}</span>
        ${hint ? `<span class="checkbox-hint">${esc(hint)}</span>` : ''}
      </span>
    </label>`;
}

export function switchHtml({ name, label, checked = false, disabled = false, id = '' }) {
  const inputId = id || uid('sw');
  return `
    <label class="switch" for="${esc(inputId)}">
      <input type="checkbox" id="${esc(inputId)}" name="${esc(name)}" ${checked ? 'checked' : ''} ${disabled ? 'disabled' : ''}>
      <span class="switch-track" aria-hidden="true"></span>
      <span class="switch-label">${esc(label)}</span>
    </label>`;
}

export function fieldHtml({
  label, name, type = 'text', value = '', hint = '', required = false, placeholder = '',
  min, max, step, rows, options, disabled = false, id = '', span2 = false, autocomplete,
  extraAttrs = '',
}) {
  const inputId = id || uid(`f-${name || 'field'}`);
  const labelHtml = label ? `<label class="field-label" for="${esc(inputId)}">${esc(label)}${required ? ' <span class="req" aria-hidden="true">*</span>' : ''}</label>` : '';
  const hintHtml = hint ? `<div class="field-hint">${esc(hint)}</div>` : '';
  const reqAttr = required ? 'required' : '';
  const disAttr = disabled ? 'disabled' : '';
  let control;
  if (type === 'select') {
    const opts = (options || []).map((opt) => {
      const val = typeof opt === 'object' ? opt.value : opt;
      const text = typeof opt === 'object' ? opt.label : opt;
      return `<option value="${esc(val)}" ${String(val) === String(value) ? 'selected' : ''} ${typeof opt === 'object' && opt.disabled ? 'disabled' : ''}>${esc(text)}</option>`;
    }).join('');
    control = `<select class="select" id="${esc(inputId)}" name="${esc(name)}" ${reqAttr} ${disAttr}>${opts}</select>`;
  } else if (type === 'textarea') {
    control = `<textarea class="textarea ${extraAttrs.includes('mono') ? 'mono' : ''}" id="${esc(inputId)}" name="${esc(name)}" rows="${rows || 4}" placeholder="${esc(placeholder)}" ${reqAttr} ${disAttr} ${extraAttrs}>${esc(value)}</textarea>`;
  } else {
    const minAttr = min !== undefined && min !== null && min !== '' ? `min="${esc(min)}"` : '';
    const maxAttr = max !== undefined && max !== null && max !== '' ? `max="${esc(max)}"` : '';
    const stepAttr = step !== undefined && step !== null && step !== '' ? `step="${esc(step)}"` : '';
    const acAttr = autocomplete ? `autocomplete="${esc(autocomplete)}"` : '';
    control = `<input class="input" id="${esc(inputId)}" type="${esc(type)}" name="${esc(name)}" value="${esc(value)}" placeholder="${esc(placeholder)}" ${minAttr} ${maxAttr} ${stepAttr} ${reqAttr} ${disAttr} ${acAttr} ${extraAttrs}>`;
  }
  return `<div class="field ${span2 ? 'span-2' : ''}" data-field="${esc(name || '')}">${labelHtml}${control}${hintHtml}<div class="field-error" aria-live="polite"></div></div>`;
}

export function setFieldError(fieldEl, message) {
  if (!fieldEl) return;
  const errEl = fieldEl.querySelector('.field-error');
  if (message) {
    fieldEl.classList.add('has-error');
    if (errEl) errEl.textContent = message;
  } else {
    fieldEl.classList.remove('has-error');
    if (errEl) errEl.textContent = '';
  }
}

export function iconHtml(name, cls = '') {
  return icon(name, cls);
}

export function emptyStateHtml({ iconName = 'info', title, text = '', actionHtml = '' }) {
  return `
    <div class="empty-state">
      <div class="empty-icon" aria-hidden="true">${icon(iconName)}</div>
      <div class="empty-title">${esc(title)}</div>
      ${text ? `<div class="empty-text">${esc(text)}</div>` : ''}
      ${actionHtml}
    </div>`;
}

export function errorStateHtml({ title = 'Etwas ist schiefgelaufen', text = '', retryLabel = 'Erneut versuchen', retryId = 'retry-btn' }) {
  return `
    <div class="error-state" role="alert">
      <div class="empty-icon" aria-hidden="true">${icon('alertTriangle')}</div>
      <div class="empty-title">${esc(title)}</div>
      ${text ? `<div class="empty-text">${esc(text)}</div>` : ''}
      ${retryId ? `<button type="button" class="btn" id="${esc(retryId)}">${icon('refresh')}<span>${esc(retryLabel)}</span></button>` : ''}
    </div>`;
}

export function skeletonPageHtml(title = 'Wird geladen …') {
  return `
    <div class="page-header">
      <div class="page-heading">
        <div class="skeleton skeleton-title" style="width:220px;height:26px"></div>
        <div class="skeleton skeleton-line" style="width:320px"></div>
      </div>
    </div>
    <div aria-busy="true" aria-label="${esc(title)}">
      <div class="skeleton skeleton-card" style="height:120px;margin-bottom:18px"></div>
      <div class="form-grid">
        <div class="skeleton skeleton-card" style="height:180px"></div>
        <div class="skeleton skeleton-card" style="height:180px"></div>
      </div>
    </div>`;
}

/** Load an <img> with bounded retry/backoff; transient 503s recover without a toast. */
export function loadImageWithRetry(img, resolveUrl, { attempts = 4, baseDelayMs = 400, onLoad = null, onError = null } = {}) {
  const total = Math.max(1, Number(attempts) || 1);
  let cancelled = false;
  let attempt = 0;
  let retryTimer = null;
  const cacheBust = (raw) => {
    try {
      const parsed = new URL(raw, window.location.origin);
      parsed.searchParams.set('t', String(Date.now()));
      return parsed.origin === window.location.origin ? `${parsed.pathname}${parsed.search}${parsed.hash}` : parsed.href;
    } catch {
      return `${raw}${raw.includes('?') ? '&' : '?'}t=${Date.now()}`;
    }
  };
  const cleanup = () => {
    clearTimeout(retryTimer);
    retryTimer = null;
    img.onload = null;
    img.onerror = null;
  };
  const load = () => {
    if (cancelled) return;
    img.onload = () => {
      if (cancelled) return;
      cleanup();
      onLoad?.(img);
    };
    img.onerror = () => {
      if (cancelled) return;
      img.onload = null;
      img.onerror = null;
      attempt += 1;
      if (attempt >= total) {
        cleanup();
        onError?.(img);
        return;
      }
      const delay = Math.min(4000, Math.max(0, baseDelayMs) * (2 ** (attempt - 1)));
      retryTimer = setTimeout(load, delay);
    };
    const target = typeof resolveUrl === 'function' ? resolveUrl(attempt) : resolveUrl;
    img.src = cacheBust(target);
  };
  load();
  return {
    cancel() {
      cancelled = true;
      cleanup();
      img.removeAttribute('src');
    },
  };
}

export async function copyToClipboard(text) {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // fall through to legacy fallback
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}
