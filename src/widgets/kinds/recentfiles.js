import { invoke } from '@tauri-apps/api/core';
import { ago } from '../ago.js';

const REFRESH_MS = 10000;
const DEFAULT_COUNT = 6;
const MAX_COUNT = 30;

export default {
  kind: 'recentfiles',
  label: '최근 파일',
  note: '폴더에서 가장 최근에 생긴 파일을 보여주고, 누르면 열어요.',
  defaults: { folder: '', count: DEFAULT_COUNT },
  fields: [
    { key: 'folder', label: '폴더', type: 'folder', placeholder: '비워 두면 다운로드 폴더' },
    { key: 'count', label: '표시 개수', type: 'number', min: 1, max: MAX_COUNT },
  ],
  css: `
    .k-recentfiles { display: flex; flex-direction: column; }
    .k-recentfiles .list { flex: 1; min-height: 0; padding: 3.2cqmin 3.8cqmin; display: flex; flex-direction: column; gap: 0.6cqmin; overflow-x: hidden; overflow-y: auto; scrollbar-width: thin; scrollbar-color: rgba(255, 255, 255, 0.20) transparent; }
    .k-recentfiles .file { display: flex; align-items: baseline; justify-content: space-between; gap: 3cqmin; width: 100%; flex: none; border: 0; border-radius: 3.2cqmin; background: none; padding: 2.3cqmin 3cqmin; text-align: left; cursor: pointer; font-size: 5cqmin; transition: background 0.15s; }
    .k-recentfiles .file:hover { background: var(--raised); }
    .k-recentfiles .file.fail { color: var(--danger); }
    .k-recentfiles .name { flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .k-recentfiles .when { flex: none; color: var(--muted); font-size: 4.2cqmin; font-variant-numeric: tabular-nums; }
    .k-recentfiles .msg { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 1.5cqmin; text-align: center; color: var(--muted); font-size: 5.6cqmin; line-height: 1.5; padding: 0 4cqmin; }
    .k-recentfiles .msg small { font-size: 4cqmin; max-width: 100%; overflow-wrap: anywhere; }
  `,
  mount(root, ctx) {
    const folder = String(ctx.options.folder ?? '').trim();
    const count = Math.min(MAX_COUNT, Math.max(1, Math.floor(Number(ctx.options.count)) || DEFAULT_COUNT));
    let alive = true;
    let busy = false;
    let rendered = null;
    const timers = new Set();
    const list = document.createElement('div');
    list.className = 'list';

    function message(text, detail) {
      rendered = null;
      const box = document.createElement('div');
      box.className = 'msg';
      box.textContent = text;
      if (detail) {
        const small = document.createElement('small');
        small.textContent = detail;
        box.append(small);
      }
      root.replaceChildren(box);
    }

    function flash(row, name, label) {
      row.classList.add('fail');
      name.textContent = '열 수 없어요';
      const t = setTimeout(() => {
        timers.delete(t);
        row.classList.remove('fail');
        name.textContent = label;
      }, 2500);
      timers.add(t);
    }

    function draw(files) {
      if (!files.length) return message('파일이 없어요', folder);
      const same =
        rendered &&
        list.isConnected &&
        rendered.length === files.length &&
        rendered.every((r, i) => r.path === files[i].path && r.time === files[i].time && r.name === files[i].name);
      if (same) {
        for (const r of rendered) r.whenEl.textContent = ago(r.time);
        return;
      }
      const nextRendered = [];
      const rows = files.map((file) => {
        const row = document.createElement('button');
        row.className = 'file';
        row.title = file.path;
        row.innerHTML = '<span class="name"></span><span class="when"></span>';
        const name = row.querySelector('.name');
        const whenEl = row.querySelector('.when');
        name.textContent = file.name;
        whenEl.textContent = ago(file.time);
        row.addEventListener('click', async () => {
          try {
            await invoke('open_target', { target: file.path });
          } catch {
            if (alive) flash(row, name, file.name);
          }
        });
        nextRendered.push({ path: file.path, name: file.name, time: file.time, whenEl });
        return row;
      });
      rendered = nextRendered;
      if (!list.isConnected) root.replaceChildren(list);
      const top = list.scrollTop;
      list.replaceChildren(...rows);
      list.scrollTop = top;
    }

    async function refresh() {
      if (busy || !alive) return;
      busy = true;
      try {
        const files = await invoke('list_recent_files', { folder, count });
        if (alive) draw(files);
      } catch (e) {
        if (alive) message(String(e), folder);
      } finally {
        busy = false;
      }
    }

    message('불러오는 중…');
    refresh();
    const timer = setInterval(() => {
      if (!ctx.isPaused()) refresh();
    }, REFRESH_MS);
    const unsubPause = ctx.onPauseChange?.((paused) => {
      if (!paused) refresh();
    });
    return () => {
      alive = false;
      clearInterval(timer);
      timers.forEach(clearTimeout);
      unsubPause?.();
    };
  },
};
