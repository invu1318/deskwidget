import { invoke } from '@tauri-apps/api/core';

const POLL_MS = 1000;

const ICON_BODY = '<path d="M4 9v6h4l5 4V5L8 9z"/>';
const ICON_WAVES = '<path d="M16 8.5a5 5 0 0 1 0 7M18.5 6a8.5 8.5 0 0 1 0 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>';
const ICON_MUTED = '<path d="M16 9.5l5 5M21 9.5l-5 5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>';
const icon = (muted) =>
  `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">${ICON_BODY}${muted ? ICON_MUTED : ICON_WAVES}</svg>`;

export default {
  kind: 'volume',
  label: '음량',
  note: '이 PC의 소리 크기를 조절하고 음소거를 켜고 꺼요.',
  defaults: {},
  fields: [],
  css: `
    .k-volume { display: flex; flex-direction: column; justify-content: center; gap: 5cqmin; padding: 6cqmin 8cqmin; }
    .k-volume .top { display: flex; align-items: center; justify-content: space-between; gap: 4cqmin; }
    .k-volume .mute {
      display: flex; align-items: center; justify-content: center; width: 14.5cqmin; height: 14.5cqmin; flex: none;
      border: 1px solid var(--line-strong); border-radius: 99px; background: var(--raised); box-shadow: var(--pill-hi);
      color: var(--accent); cursor: pointer; padding: 0; transition: background 0.15s, color 0.15s;
    }
    .k-volume .mute svg { width: 56%; height: 56%; }
    .k-volume .mute:hover:not(:disabled) { background: var(--raised-hover); }
    .k-volume.muted .mute { color: var(--muted); }
    .k-volume .pct { font-size: 14cqmin; font-weight: 200; line-height: 1; font-variant-numeric: tabular-nums; }
    .k-volume .pct small { font-size: 5cqmin; color: var(--muted); margin-left: 1cqmin; font-weight: 400; }
    .k-volume.muted .pct { color: var(--muted); }
    .k-volume .slider { width: 100%; height: 8cqmin; margin: 0; accent-color: var(--accent); cursor: pointer; }
    .k-volume .slider:disabled, .k-volume .mute:disabled { opacity: 0.4; cursor: default; }
    .k-volume .msg { text-align: center; color: var(--muted); font-size: 4.6cqmin; min-height: 1.4em; }
  `,
  mount(root, ctx) {
    let alive = true;
    root.innerHTML =
      '<div class="top"><button class="mute" aria-label="음소거"></button><div class="pct"><span class="n">—</span><small>%</small></div></div>' +
      '<input class="slider" type="range" min="0" max="100" step="1" value="0" aria-label="음량" /><div class="msg"></div>';
    const mute = root.querySelector('.mute');
    const n = root.querySelector('.n');
    const slider = root.querySelector('.slider');
    const msg = root.querySelector('.msg');

    let muted = false;
    let shownMuted = false;
    let dragging = false;
    mute.innerHTML = icon(false);

    function show(state) {
      muted = Boolean(state.muted);
      root.classList.toggle('muted', muted);
      if (muted !== shownMuted) {
        shownMuted = muted;
        mute.innerHTML = icon(muted);
      }
      mute.setAttribute('aria-pressed', String(muted));
      if (!dragging) {
        slider.value = state.level;
        n.textContent = state.level;
      }
      slider.disabled = mute.disabled = false;
      msg.textContent = muted ? '음소거 중' : '';
    }

    function unavailable(text) {
      slider.disabled = mute.disabled = true;
      n.textContent = '—';
      msg.textContent = text;
    }

    // 요청은 항상 하나씩만 보낸다. 슬라이더를 끄는 동안 쌓이는 값은 마지막 것만 남겨 보낸다.
    let busy = false;
    let wantPoll = false;
    let pendingLevel = null;
    let pendingMute = null;

    async function pump() {
      if (busy) return;
      busy = true;
      try {
        while (alive && (pendingLevel !== null || pendingMute !== null || wantPoll)) {
          let call;
          if (pendingLevel !== null) {
            call = invoke('set_volume', { level: pendingLevel });
            pendingLevel = null;
          } else if (pendingMute !== null) {
            call = invoke('set_muted', { muted: pendingMute });
            pendingMute = null;
          } else {
            call = invoke('get_volume');
            wantPoll = false;
          }
          try {
            const state = await call;
            // 이 사이에 사용자가 또 조작했다면 그 값이 곧 화면을 정하므로 낡은 응답은 버린다.
            if (alive && pendingLevel === null && pendingMute === null) show(state);
          } catch (e) {
            if (alive) unavailable(String(e));
          }
        }
      } finally {
        busy = false;
      }
    }

    function poll() {
      if (!alive || ctx.isPaused()) return;
      wantPoll = true;
      pump();
    }

    const endDrag = () => {
      dragging = false;
    };
    slider.addEventListener('pointerdown', () => {
      dragging = true;
    });
    slider.addEventListener('pointerup', endDrag);
    slider.addEventListener('pointercancel', endDrag);
    slider.addEventListener('lostpointercapture', endDrag);
    window.addEventListener('pointerup', endDrag);
    window.addEventListener('pointercancel', endDrag);
    slider.addEventListener('input', () => {
      n.textContent = slider.value;
      pendingLevel = Number(slider.value);
      pump();
    });
    mute.addEventListener('click', () => {
      pendingMute = !muted;
      pump();
    });

    unavailable('');
    wantPoll = true;
    pump();
    const timer = setInterval(poll, POLL_MS);
    const unsubPause = ctx.onPauseChange?.((paused) => {
      if (!paused) poll();
    });
    return () => {
      alive = false;
      clearInterval(timer);
      window.removeEventListener('pointerup', endDrag);
      window.removeEventListener('pointercancel', endDrag);
      unsubPause?.();
    };
  },
};
