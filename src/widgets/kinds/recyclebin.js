import { invoke } from '@tauri-apps/api/core';

const REFRESH_MS = 10000;
const CONFIRM_MS = 6000;

export default {
  kind: 'recyclebin',
  label: '휴지통',
  note: '휴지통에 쌓인 항목 수와 크기를 보여주고, 비울 수 있어요.',
  defaults: {},
  fields: [],
  css: `
    .k-recyclebin { display: flex; flex-direction: column; align-items: center; justify-content: space-evenly; gap: 3cqmin; padding: 6cqmin 8cqmin; text-align: center; }
    .k-recyclebin .count { font-size: 16cqmin; font-weight: 200; line-height: 1; font-variant-numeric: tabular-nums; }
    .k-recyclebin .count small { font-size: 6cqmin; color: var(--muted); margin-left: 1.5cqmin; font-weight: 400; }
    .k-recyclebin .size { font-size: 6cqmin; color: var(--muted); font-variant-numeric: tabular-nums; }
    .k-recyclebin .actions { display: flex; align-items: center; justify-content: center; gap: 2.6cqmin; flex-wrap: wrap; min-height: 11cqmin; }
    .k-recyclebin .warn { font-size: 4.6cqmin; color: var(--danger); }
    .k-recyclebin button {
      border: 1px solid var(--line-strong); background: var(--raised); box-shadow: var(--pill-hi);
      color: var(--text); border-radius: 99px; padding: 2cqmin 5.5cqmin; font-size: 5cqmin;
      cursor: pointer; white-space: nowrap; transition: background 0.15s, border-color 0.15s, filter 0.15s;
    }
    .k-recyclebin button:hover:not(:disabled) { background: var(--raised-hover); border-color: rgba(255, 255, 255, 0.34); }
    .k-recyclebin button:disabled { opacity: 0.42; cursor: default; }
    .k-recyclebin button.danger {
      background: var(--danger); border-color: transparent; color: var(--on-accent); font-weight: 600;
      box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.40), 0 4px 14px color-mix(in srgb, var(--danger) 35%, transparent);
    }
    .k-recyclebin button.danger:hover:not(:disabled) { background: var(--danger); filter: brightness(1.06); }
    .k-recyclebin .status { font-size: 4.6cqmin; color: var(--muted); min-height: 1.4em; }
    .k-recyclebin .status.fail { color: var(--danger); }
    .k-recyclebin .err { flex: 1; display: flex; align-items: center; justify-content: center; color: var(--muted); font-size: 5.6cqmin; }
  `,
  mount(root, ctx) {
    let alive = true;
    // 읽기와 비우기는 따로 센다. 읽는 중에도 비우기 상태는 그대로 지켜져야 한다.
    let inflight = null;
    let again = false;
    let emptying = false;
    // 비우기 앞뒤로 올리는 세대. 그 전에 시작한 읽기는 낡은 값이라 버린다.
    let epoch = 0;
    let items = 0;
    let hasError = false;
    let confirming = false;
    let confirmTimer = 0;
    let statusTimer = 0;
    let actionMode = null;

    root.innerHTML =
      '<div class="count"><span class="n">—</span><small>개</small></div><div class="size"></div>' +
      '<div class="actions"></div><div class="status"></div>';
    const n = root.querySelector('.n');
    const size = root.querySelector('.size');
    const actions = root.querySelector('.actions');
    const status = root.querySelector('.status');

    const button = (text, cls, onClick) => {
      const b = document.createElement('button');
      b.textContent = text;
      if (cls) b.className = cls;
      b.addEventListener('click', onClick);
      return b;
    };

    function say(text, fail = false) {
      clearTimeout(statusTimer);
      statusTimer = 0;
      status.textContent = text;
      status.classList.toggle('fail', fail);
    }

    function stopConfirming() {
      confirming = false;
      clearTimeout(confirmTimer);
      confirmTimer = 0;
      drawActions();
    }

    const warnEl = document.createElement('span');
    warnEl.className = 'warn';
    warnEl.textContent = '되돌릴 수 없어요. 정말 비울까요?';
    const confirmBtn = button('비우기', 'danger', empty);
    const cancelBtn = button('취소', '', stopConfirming);
    const askBtn = button('휴지통 비우기', '', () => {
      if (emptying || hasError || items === 0) return;
      confirming = true;
      say('');
      clearTimeout(confirmTimer);
      confirmTimer = setTimeout(stopConfirming, CONFIRM_MS);
      drawActions();
    });

    // 비운 파일은 되돌릴 수 없으므로 버튼을 한 번 더 눌러야 비운다.
    function drawActions() {
      const mode = confirming ? 'confirm' : 'idle';
      if (mode !== actionMode) {
        actionMode = mode;
        if (confirming) actions.replaceChildren(warnEl, confirmBtn, cancelBtn);
        else actions.replaceChildren(askBtn);
      }
      if (!confirming) {
        askBtn.textContent = emptying ? '비우는 중…' : '휴지통 비우기';
        askBtn.disabled = emptying || hasError || items === 0;
      }
    }

    async function read() {
      const mine = epoch;
      try {
        const bin = await invoke('get_recycle_bin');
        if (!alive || mine !== epoch) return;
        hasError = false;
        items = bin.items;
        n.textContent = bin.items.toLocaleString('ko-KR');
        size.textContent = bin.items ? `${bin.size.value} ${bin.size.unit}` : '비어 있어요';
        if (!confirming) drawActions();
      } catch {
        if (!alive || mine !== epoch) return;
        hasError = true;
        items = 0;
        n.textContent = '—';
        size.textContent = '휴지통을 읽지 못했어요';
        if (confirming) stopConfirming();
        else drawActions();
      }
    }

    // 읽는 중에 또 부르면 새로 시작하지 않고, 진행 중인 읽기가 끝난 뒤 한 번 더 읽는다.
    function refresh() {
      if (!alive) return Promise.resolve();
      if (inflight) {
        again = true;
        return inflight;
      }
      inflight = (async () => {
        try {
          do {
            again = false;
            await read();
          } while (again && alive);
        } finally {
          inflight = null;
        }
      })();
      return inflight;
    }

    async function empty() {
      if (emptying) return;
      clearTimeout(confirmTimer);
      confirmTimer = 0;
      confirming = false;
      emptying = true;
      epoch++;
      drawActions();
      try {
        try {
          await invoke('empty_recycle_bin');
          if (!alive) return;
          say('비웠어요');
          statusTimer = setTimeout(() => {
            statusTimer = 0;
            if (alive) say('');
          }, 3000);
        } catch (e) {
          if (!alive) return;
          say(String(e), true);
        }
        epoch++;
        await refresh();
      } finally {
        emptying = false;
      }
      if (alive) drawActions();
    }

    drawActions();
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
      clearTimeout(confirmTimer);
      clearTimeout(statusTimer);
      unsubPause?.();
    };
  },
};
