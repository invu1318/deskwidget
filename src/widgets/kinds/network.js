import { invoke } from '@tauri-apps/api/core';

const ROWS = [
  { key: 'down', label: '다운로드', arrow: '↓' },
  { key: 'up', label: '업로드', arrow: '↑' },
];

export default {
  kind: 'network',
  label: '네트워크 속도',
  note: '지금의 다운로드·업로드 속도를 보여줘요.',
  defaults: {},
  fields: [],
  css: `
    .k-network { display: flex; flex-direction: column; justify-content: space-evenly; padding: 6cqmin 8cqmin; }
    .k-network .row { display: flex; align-items: baseline; justify-content: space-between; gap: 3cqmin; }
    .k-network .name { color: var(--muted); font-size: 5cqmin; white-space: nowrap; }
    .k-network .arrow { color: var(--accent); margin-right: 1.5cqmin; text-shadow: 0 0 10px color-mix(in srgb, var(--accent) 40%, transparent); }
    .k-network .val { font-size: 11.5cqmin; font-weight: 200; line-height: 1; letter-spacing: -0.02em; font-variant-numeric: tabular-nums; white-space: nowrap; }
    .k-network .unit { font-size: 4.8cqmin; color: var(--muted); margin-left: 1.5cqmin; }
    .k-network .err { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--muted); font-size: 5.6cqmin; }
  `,
  mount(root, ctx) {
    let alive = true;
    const rows = ROWS.map(({ key, label, arrow }) => {
      const row = document.createElement('div');
      row.className = 'row';
      row.innerHTML = '<span class="name"><span class="arrow"></span><span class="label"></span></span><span><span class="val">—</span><span class="unit"></span></span>';
      row.querySelector('.arrow').textContent = arrow;
      row.querySelector('.label').textContent = label;
      return { key, row, val: row.querySelector('.val'), unit: row.querySelector('.unit') };
    });
    root.replaceChildren(...rows.map((r) => r.row));

    let busy = false;
    async function tick() {
      if (busy || ctx.isPaused()) return;
      busy = true;
      try {
        const speed = await invoke('get_network_speed');
        if (!alive) return;
        if (!rows[0].row.isConnected) root.replaceChildren(...rows.map((r) => r.row));
        for (const r of rows) {
          r.val.textContent = speed[r.key].value;
          r.unit.textContent = speed[r.key].unit;
        }
      } catch {
        if (!alive) return;
        const err = document.createElement('div');
        err.className = 'err';
        err.textContent = '네트워크 속도를 읽지 못했어요.';
        root.replaceChildren(err);
      } finally {
        busy = false;
      }
    }

    tick();
    const timer = setInterval(tick, 2000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  },
};
