// German formatting helpers.
const numberFmt = new Intl.NumberFormat('de-DE');
const oneDecimalFmt = new Intl.NumberFormat('de-DE', { maximumFractionDigits: 1 });
const dateTimeFmt = new Intl.DateTimeFormat('de-DE', { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' });
const dateFmt = new Intl.DateTimeFormat('de-DE', { day: '2-digit', month: '2-digit', year: 'numeric' });
const timeFmt = new Intl.DateTimeFormat('de-DE', { hour: '2-digit', minute: '2-digit' });
const timeSecFmt = new Intl.DateTimeFormat('de-DE', { hour: '2-digit', minute: '2-digit', second: '2-digit' });
const weekdayFmt = new Intl.DateTimeFormat('de-DE', { weekday: 'long' });

export function toDate(value) {
  if (!value) return null;
  if (value instanceof Date) return Number.isNaN(value.getTime()) ? null : value;
  if (typeof value === 'number') {
    // seconds vs milliseconds heuristic
    const ms = value < 1e12 ? value * 1000 : value;
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  const d = new Date(value);
  return Number.isNaN(d.getTime()) ? null : d;
}

export function fmtBytes(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n < 0) return '–';
  if (n < 1024) return `${numberFmt.format(Math.round(n))} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = n / 1024;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  return `${oneDecimalFmt.format(value)} ${units[idx]}`;
}

export function fmtPercent(value) {
  const n = Number(value);
  if (!Number.isFinite(n)) return '–';
  return `${oneDecimalFmt.format(n)} %`;
}

export function fmtNumber(value) {
  const n = Number(value);
  if (!Number.isFinite(n)) return '–';
  return oneDecimalFmt.format(n);
}

export function pad2(n) {
  return String(n).padStart(2, '0');
}

export function fmtDuration(seconds) {
  const total = Math.max(0, Math.round(Number(seconds) || 0));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}:${pad2(m)}:${pad2(s)}`;
  return `${m}:${pad2(s)}`;
}

export function fmtDurationHuman(seconds) {
  const total = Math.max(0, Math.round(Number(seconds) || 0));
  if (total < 60) return `${total} Sek.`;
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h} Std. ${m} Min.`;
  return `${m} Min. ${s} Sek.`;
}

export function fmtUptime(seconds) {
  const total = Math.max(0, Math.round(Number(seconds) || 0));
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const mins = Math.floor((total % 3600) / 60);
  if (days > 0) return `${days} T ${hours} Std. ${mins} Min.`;
  if (hours > 0) return `${hours} Std. ${mins} Min.`;
  return `${mins} Min.`;
}

export function fmtDateTime(value) {
  const d = toDate(value);
  return d ? dateTimeFmt.format(d) : '–';
}

export function fmtDate(value) {
  const d = toDate(value);
  return d ? dateFmt.format(d) : '–';
}

export function fmtTime(value, withSeconds = false) {
  const d = toDate(value);
  if (!d) return '–';
  return (withSeconds ? timeSecFmt : timeFmt).format(d);
}

export function fmtWeekday(value) {
  const d = toDate(value);
  return d ? weekdayFmt.format(d) : '–';
}

export function fmtRelative(value) {
  const d = toDate(value);
  if (!d) return '–';
  const diff = Math.round((Date.now() - d.getTime()) / 1000);
  if (diff < 0) return 'in Kürze';
  if (diff < 5) return 'gerade eben';
  if (diff < 60) return `vor ${diff} Sek.`;
  if (diff < 3600) return `vor ${Math.floor(diff / 60)} Min.`;
  if (diff < 86400) return `vor ${Math.floor(diff / 3600)} Std.`;
  if (diff < 7 * 86400) return `vor ${Math.floor(diff / 86400)} T`;
  return fmtDate(d);
}

export function localDateStr(value = new Date()) {
  const d = toDate(value) || new Date();
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
}

export function localDateTimeInputStr(value = new Date()) {
  const d = toDate(value) || new Date();
  return `${localDateStr(d)}T${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

export function dateFromItem(item) {
  if (!item) return '';
  if (item.date) return String(item.date).slice(0, 10);
  const d = toDate(item.mtime);
  return d ? localDateStr(d) : '';
}

export function fmtDateHeading(dateStr) {
  if (!dateStr) return 'Unbekanntes Datum';
  const d = toDate(`${dateStr}T12:00:00`);
  if (!d) return dateStr;
  return `${weekdayFmt.format(d)}, ${dateFmt.format(d)}`;
}

export function truncateMiddle(text, max = 32) {
  const s = String(text ?? '');
  if (s.length <= max) return s;
  const half = Math.floor((max - 1) / 2);
  return `${s.slice(0, half)}…${s.slice(-half)}`;
}
