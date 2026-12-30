// Compact system vitals widget: poll /system/stats every 2s, client-side sparkline history.
import { el, esc, uid } from '../dom.js';
import { icon } from '../icons.js';
import { api } from '../api.js';
import { fmtBytes, fmtPercent, fmtNumber, fmtUptime, fmtTime } from '../format.js';

const MAX_HISTORY = 60;

export function sparklinePaths(values, width = 96, height = 26) {
  const list = values.filter((v) => Number.isFinite(v));
  if (list.length < 2) return { line: '', area: '' };
  const max = 100;
  const stepX = width / (list.length - 1);
  const points = list.map((value, index) => {
    const x = index * stepX;
    const clamped = Math.max(0, Math.min(max, value));
    const y = (height - 2) - (clamped / max) * (height - 5) + 1;
    return [Number(x.toFixed(2)), Number(y.toFixed(2))];
  });
  const line = points.map(([x, y], i) => `${i === 0 ? 'M' : 'L'}${x},${y}`).join(' ');
  const area = `${line} L${width},${height} L0,${height} Z`;
  return { line, area };
}

export function sparklineHtml(values, cls = '', width = 96, height = 26) {
  const { line, area } = sparklinePaths(values, width, height);
  return `<svg viewBox="0 0 ${width} ${height}" preserveAspectRatio="none" aria-hidden="true" focusable="false"><path class="area" d="${area}"/><path class="line" d="${line}"/></svg>`;
}

function meterClass(percent) {
  if (percent >= 90) return 'meter meter-danger';
  if (percent >= 75) return 'meter meter-warn';
  return 'meter';
}

export function createSystemWidget({ intervalMs = 2000, onStats = null } = {}) {
  const history = { cpu: [], ram: [], gpu: [] };
  const panelId = uid('vitals-panel');
  const node = el(`
    <div class="system-widget">
      <button type="button" class="vitals-pill" aria-expanded="false" aria-controls="${panelId}" aria-label="Systemwerte ein-/ausblenden">
        <span class="vital-mini" title="CPU-Auslastung">${icon('cpu')}<span>CPU</span><b data-vital="cpu-pill">–</b></span>
        <span class="vital-mini ram" title="RAM-Auslastung">${icon('ram')}<span>RAM</span><b data-vital="ram-pill">–</b></span>
        <span class="vital-mini gpu optional" title="GPU-Auslastung">${icon('gpu')}<span>GPU</span><b data-vital="gpu-pill">–</b></span>
        <span class="chevron" aria-hidden="true">${icon('chevronDown')}</span>
      </button>
      <div class="vitals-panel" id="${panelId}" hidden>
        <div class="vitals-panel-head">
          <span class="vitals-panel-title">${icon('activity')}<span>Systemstatus</span></span>
          <span class="text-xs muted" data-vital="updated">–</span>
        </div>
        <div class="vital-row" data-vital-row="cpu">
          <div class="vital-row-head">
            <span class="vital-row-label">${icon('cpu')}CPU</span>
            <span class="vital-row-value" data-vital="cpu-value">–</span>
          </div>
          <div class="vital-row-bottom">
            <div class="${meterClass(0)}" data-vital="cpu-meter"><span style="width:0%"></span></div>
            <span class="sparkline" data-spark="cpu"></span>
          </div>
        </div>
        <div class="vital-row" data-vital-row="ram">
          <div class="vital-row-head">
            <span class="vital-row-label">${icon('ram')}Arbeitsspeicher</span>
            <span class="vital-row-value" data-vital="ram-value">–</span>
          </div>
          <div class="vital-row-bottom">
            <div class="${meterClass(0)}" data-vital="ram-meter"><span style="width:0%"></span></div>
            <span class="sparkline ram" data-spark="ram"></span>
          </div>
        </div>
        <div class="vital-row" data-vital-row="gpu">
          <div class="vital-row-head">
            <span class="vital-row-label">${icon('gpu')}GPU</span>
            <span class="vital-row-value" data-vital="gpu-value">–</span>
          </div>
          <div class="vital-row-bottom">
            <div class="${meterClass(0)}" data-vital="gpu-meter"><span style="width:0%"></span></div>
            <span class="sparkline gpu" data-spark="gpu"></span>
          </div>
        </div>
        <div class="vital-row" data-vital-row="disk">
          <div class="vital-row-head">
            <span class="vital-row-label">${icon('hardDrive')}Speicher <span data-vital="disk-mount"></span></span>
            <span class="vital-row-value" data-vital="disk-value">–</span>
          </div>
          <div class="vital-row-bottom">
            <div class="${meterClass(0)}" data-vital="disk-meter"><span style="width:0%"></span></div>
          </div>
        </div>
        <div class="system-mini-grid">
          <div class="system-mini"><span class="label">Load (1m)</span><span class="value" data-vital="load">–</span></div>
          <div class="system-mini"><span class="label">Host-Laufzeit</span><span class="value" data-vital="uptime">–</span></div>
          <div class="system-mini"><span class="label">CPU-Temp.</span><span class="value" data-vital="cpu-temp">–</span></div>
          <div class="system-mini"><span class="label">GPU-Temp.</span><span class="value" data-vital="gpu-temp">–</span></div>
        </div>
        <div class="text-xs muted" data-vital="error" hidden></div>
      </div>
    </div>`);

  const pill = node.querySelector('.vitals-pill');
  const panel = node.querySelector('.vitals-panel');
  const q = (sel) => node.querySelector(`[data-vital="${sel}"]`);

  const setExpanded = (expanded) => {
    pill.setAttribute('aria-expanded', String(expanded));
    panel.hidden = !expanded;
  };

  const onDocClick = (event) => {
    if (panel.hidden) return;
    if (event.target instanceof Node && !node.contains(event.target)) setExpanded(false);
  };
  const onKeydown = (event) => {
    if (event.key === 'Escape' && !panel.hidden) {
      setExpanded(false);
      pill.focus();
    }
  };
  pill.addEventListener('click', () => setExpanded(panel.hidden));
  document.addEventListener('click', onDocClick);
  document.addEventListener('keydown', onKeydown);

  const setMeter = (key, percent) => {
    const meter = node.querySelector(`[data-vital="${key}-meter"]`);
    if (!meter) return;
    meter.className = meterClass(percent);
    const bar = meter.querySelector('span');
    if (bar) bar.style.width = `${Math.max(0, Math.min(100, percent || 0))}%`;
  };

  const pushHistory = (key, value) => {
    if (!Number.isFinite(value)) return;
    const arr = history[key];
    arr.push(value);
    if (arr.length > MAX_HISTORY) arr.shift();
    const spark = node.querySelector(`[data-spark="${key}"]`);
    if (spark) spark.innerHTML = sparklineHtml(arr, '', 96, 26);
  };

  function applyStats(stats) {
    const cpu = stats?.cpu || {};
    const mem = stats?.memory || {};
    const gpu = stats?.gpu || null;
    const disk = stats?.disk || {};

    const cpuUsage = Number(cpu.usage_percent);
    const ramUsage = Number(mem.usage_percent);
    const gpuUsage = gpu ? Number(gpu.usage_percent) : null;

    q('cpu-pill').textContent = Number.isFinite(cpuUsage) ? `${Math.round(cpuUsage)}%` : '–';
    q('ram-pill').textContent = Number.isFinite(ramUsage) ? `${Math.round(ramUsage)}%` : '–';
    const gpuPillWrap = q('gpu-pill').closest('.vital-mini');
    if (gpuPillWrap) gpuPillWrap.style.display = gpu ? '' : 'none';
    q('gpu-pill').textContent = Number.isFinite(gpuUsage) ? `${Math.round(gpuUsage)}%` : '–';

    q('cpu-value').textContent = Number.isFinite(cpuUsage)
      ? `${fmtPercent(cpuUsage)}${Number.isFinite(Number(cpu.temperature_c)) ? ` · ${fmtNumber(cpu.temperature_c)} °C` : ''}`
      : '–';
    setMeter('cpu', cpuUsage);
    pushHistory('cpu', cpuUsage);

    q('ram-value').textContent = Number.isFinite(ramUsage)
      ? `${fmtPercent(ramUsage)} · ${fmtBytes(mem.used_bytes)} / ${fmtBytes(mem.total_bytes)}`
      : '–';
    setMeter('ram', ramUsage);
    pushHistory('ram', ramUsage);

    const gpuRow = node.querySelector('[data-vital-row="gpu"]');
    if (gpuRow) gpuRow.hidden = !gpu;
    if (gpu) {
      q('gpu-value').textContent = Number.isFinite(gpuUsage)
        ? `${fmtPercent(gpuUsage)}${Number.isFinite(Number(gpu.temperature_c)) ? ` · ${fmtNumber(gpu.temperature_c)} °C` : ''}`
        : '–';
      setMeter('gpu', gpuUsage);
      pushHistory('gpu', gpuUsage);
    }

    const diskUsage = Number(disk.usage_percent);
    const diskFree = Number(disk.total_bytes) - Number(disk.used_bytes);
    q('disk-value').textContent = Number.isFinite(diskUsage)
      ? `${fmtPercent(diskUsage)} · ${fmtBytes(disk.used_bytes)} / ${fmtBytes(disk.total_bytes)}${Number.isFinite(diskFree) && diskFree > 0 ? ` (${fmtBytes(diskFree)} frei)` : ''}`
      : '–';
    q('disk-mount').textContent = disk.mount ? `(${disk.mount})` : '';
    setMeter('disk', diskUsage);

    q('load').textContent = Number.isFinite(Number(cpu.load_1m)) ? fmtNumber(cpu.load_1m) : '–';
    q('uptime').textContent = Number.isFinite(Number(stats?.uptime_seconds)) ? fmtUptime(stats.uptime_seconds) : '–';
    q('cpu-temp').textContent = Number.isFinite(Number(cpu.temperature_c)) ? `${fmtNumber(cpu.temperature_c)} °C` : '–';
    q('gpu-temp').textContent = gpu && Number.isFinite(Number(gpu.temperature_c)) ? `${fmtNumber(gpu.temperature_c)} °C` : '–';
    q('updated').textContent = stats?.generated_at ? `Stand ${fmtTime(stats.generated_at, true)}` : 'Live';
    q('error').hidden = true;
    if (typeof onStats === 'function') onStats(stats);
  }

  let destroyed = false;
  let inFlight = false;

  async function poll() {
    if (destroyed || inFlight || document.hidden) return;
    inFlight = true;
    try {
      const stats = await api('/system/stats', { timeout: 8000 });
      if (destroyed) return;
      applyStats(stats);
    } catch (err) {
      if (destroyed) return;
      const errEl = q('error');
      if (errEl) {
        errEl.hidden = false;
        errEl.textContent = err?.status === 403
          ? 'Keine Berechtigung für Systemwerte.'
          : 'Systemwerte derzeit nicht verfügbar.';
      }
    } finally {
      inFlight = false;
    }
  }

  const timer = setInterval(poll, intervalMs);
  const onVisibility = () => {
    if (!document.hidden) poll();
  };
  document.addEventListener('visibilitychange', onVisibility);
  poll();

  return {
    node,
    destroy() {
      destroyed = true;
      clearInterval(timer);
      document.removeEventListener('click', onDocClick);
      document.removeEventListener('keydown', onKeydown);
      document.removeEventListener('visibilitychange', onVisibility);
    },
  };
}
