const pad = (n) => String(n).padStart(2, '0');

function beep() {
  try {
    const ac = new AudioContext();
    ac.resume();
    const gain = ac.createGain();
    gain.connect(ac.destination);
    [0, 0.25, 0.5].forEach((at) => {
      const osc = ac.createOscillator();
      osc.frequency.value = 880;
      osc.connect(gain);
      gain.gain.setValueAtTime(0.15, ac.currentTime + at);
      gain.gain.setValueAtTime(0, ac.currentTime + at + 0.15);
      osc.start(ac.currentTime + at);
      osc.stop(ac.currentTime + at + 0.16);
    });
    setTimeout(() => ac.close(), 1500);
  } catch {}
}

export default {
  kind: 'timer',
  label: '타이머',
  note: '집중과 휴식을 번갈아 알려 주는 뽀모도로 타이머예요.',
  defaults: { focusMinutes: 25, breakMinutes: 5, sound: true },
  fields: [
    { key: 'focusMinutes', label: '집중 시간(분)', type: 'number', min: 1, max: 180 },
    { key: 'breakMinutes', label: '휴식 시간(분)', type: 'number', min: 1, max: 60 },
    { key: 'sound', label: '끝나면 소리 내기', type: 'toggle' },
  ],
  css: `
    .k-timer { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 3.5cqmin; padding: 6cqmin; }
    .k-timer .phase { font-size: 6.4cqmin; font-weight: 600; color: var(--muted); }
    .k-timer .phase.focus { color: var(--accent); }
    .k-timer .time { font-size: 27cqmin; font-weight: 200; line-height: 1; letter-spacing: -0.02em; font-variant-numeric: tabular-nums; white-space: nowrap; }
    .k-timer .bar { width: 82%; height: 2cqmin; min-height: 4px; background: var(--bar-bg); border-radius: 99px; overflow: hidden; }
    .k-timer .bar i { display: block; height: 100%; width: 0; background: var(--accent); border-radius: 99px; box-shadow: 0 0 10px color-mix(in srgb, var(--accent) 45%, transparent); }
    .k-timer .btns { display: flex; gap: 3cqmin; }
    .k-timer button {
      font: inherit; font-size: 5.2cqmin; padding: 2cqmin 5.5cqmin; color: var(--text);
      background: var(--raised); border: 1px solid var(--line-strong); border-radius: 99px;
      box-shadow: var(--pill-hi); cursor: pointer; transition: background 0.15s, filter 0.15s;
    }
    .k-timer button:hover { background: var(--raised-hover); }
    .k-timer button.main {
      background: var(--accent); border-color: transparent; color: var(--on-accent);
      font-weight: 600; box-shadow: var(--accent-glow);
    }
    .k-timer button.main:hover { background: var(--accent); filter: brightness(1.08); }
  `,
  mount(root, ctx) {
    const mins = (v, d) => Math.max(1, Number(v) || d);
    const focusLen = mins(ctx.options.focusMinutes, 25) * 60000;
    const breakLen = mins(ctx.options.breakMinutes, 5) * 60000;
    const length = (phase) => (phase === 'focus' ? focusLen : breakLen);

    // phase, running, endAt(실행 중 종료 시각), left(멈춘 동안 남은 ms)
    let dirty = false;
    const s = ctx.data?.phase
      ? { ...ctx.data }
      : { phase: 'focus', running: false, endAt: 0, left: focusLen, configuredFocus: focusLen, configuredBreak: breakLen };

    const hasConfigured = typeof s.configuredFocus === 'number' && typeof s.configuredBreak === 'number';
    if (!s.running) {
      const curLen = length(s.phase);
      if (hasConfigured) {
        const prevLen = s.phase === 'focus' ? s.configuredFocus : s.configuredBreak;
        if (prevLen !== curLen) {
          s.left = curLen;
          dirty = true;
        }
      } else {
        const defaultLen = s.phase === 'focus' ? 25 * 60000 : 5 * 60000;
        if ((s.left === defaultLen && curLen !== defaultLen) || s.left > curLen) {
          s.left = curLen;
          dirty = true;
        }
      }
    }
    if (s.configuredFocus !== focusLen || s.configuredBreak !== breakLen) {
      s.configuredFocus = focusLen;
      s.configuredBreak = breakLen;
      dirty = true;
    }

    const save = () => ctx.saveData({ ...s });
    if (dirty) save();

    const phaseEl = document.createElement('div');
    const time = document.createElement('div');
    time.className = 'time';
    const bar = document.createElement('div');
    bar.className = 'bar';
    const fill = document.createElement('i');
    bar.append(fill);
    const btns = document.createElement('div');
    btns.className = 'btns';
    const go = document.createElement('button');
    go.className = 'main';
    const reset = document.createElement('button');
    reset.textContent = '초기화';
    btns.append(go, reset);
    root.replaceChildren(phaseEl, time, bar, btns);

    let alive = true;
    let tickTimer = 0;
    let alarmTimer = 0;

    function scheduleAlarm() {
      clearTimeout(alarmTimer);
      alarmTimer = 0;
      if (!alive || !s.running) return;
      const delay = Math.min(2147483647, Math.max(0, s.endAt - Date.now()));
      alarmTimer = setTimeout(() => {
        alarmTimer = 0;
        if (!alive || !s.running) return;
        remaining();
        scheduleAlarm();
        if (!ctx.isPaused()) draw();
      }, delay);
    }

    function syncTimers() {
      if (!alive || !s.running) {
        clearInterval(tickTimer);
        tickTimer = 0;
        clearTimeout(alarmTimer);
        alarmTimer = 0;
        return;
      }
      scheduleAlarm();
      if (ctx.isPaused()) {
        clearInterval(tickTimer);
        tickTimer = 0;
      } else if (!tickTimer) {
        tickTimer = setInterval(draw, 250);
      }
    }

    function remaining() {
      if (!s.running) return s.left;
      const now = Date.now();
      if (s.endAt <= now) {
        // 페이지가 오래 멈춰 있었어도 O(1) 나머지 연산으로 지나간 단계를 한 번에 따라잡는다.
        const nextPhase = s.phase === 'focus' ? 'break' : 'focus';
        const curLen = length(s.phase);
        const nextLen = length(nextPhase);
        const cycle = curLen + nextLen;
        const rem = (now - s.endAt) % cycle;
        if (rem < nextLen) {
          s.phase = nextPhase;
          s.endAt = now + (nextLen - rem);
        } else {
          s.endAt = now + (cycle - rem);
        }
        if (ctx.options.sound) beep();
        save();
        scheduleAlarm();
      }
      return s.endAt - now;
    }

    function draw() {
      const left = Math.max(0, remaining());
      const sec = Math.ceil(left / 1000);
      const pct = Math.min(100, Math.max(0, (1 - left / length(s.phase)) * 100));
      phaseEl.className = s.phase === 'focus' ? 'phase focus' : 'phase';
      phaseEl.textContent = s.phase === 'focus' ? '집중' : '휴식';
      time.textContent = `${pad(Math.floor(sec / 60))}:${pad(sec % 60)}`;
      fill.style.width = `${pct}%`;
      go.textContent = s.running ? '일시정지' : '시작';
    }

    go.onclick = () => {
      if (s.running) {
        s.left = Math.max(0, remaining());
        s.running = false;
      } else {
        s.endAt = Date.now() + s.left;
        s.running = true;
      }
      save();
      draw();
      syncTimers();
    };
    reset.onclick = () => {
      Object.assign(s, {
        phase: 'focus',
        running: false,
        endAt: 0,
        left: focusLen,
        configuredFocus: focusLen,
        configuredBreak: breakLen,
      });
      save();
      draw();
      syncTimers();
    };

    const unsubPause = ctx.onPauseChange?.((paused) => {
      if (!alive) return;
      syncTimers();
      if (!paused) draw();
    });

    draw();
    syncTimers();
    return () => {
      alive = false;
      clearInterval(tickTimer);
      clearTimeout(alarmTimer);
      unsubPause?.();
    };
  },
};
