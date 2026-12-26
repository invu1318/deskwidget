const DAYS = ['일', '월', '화', '수', '목', '금', '토'];
const RETENTION_DAYS = 365;

function cutoffDateKey(now = new Date()) {
  const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() - RETENTION_DAYS);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

function pruneChecks(checks, activeIds, now = new Date()) {
  const cutoff = cutoffDateKey(now);
  const next = {};
  let pruned = false;
  for (const [dateKey, entry] of Object.entries(checks)) {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(dateKey) || dateKey < cutoff) {
      pruned = true;
      continue;
    }
    const day = {};
    for (const [id, done] of Object.entries(entry)) {
      if (done === true && activeIds.has(id)) day[id] = true;
      else pruned = true;
    }
    if (Object.keys(day).length) next[dateKey] = day;
    else pruned = true;
  }
  return { checks: next, pruned };
}

function readChecks(raw) {
  const out = {};
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return out;
  for (const [dateKey, entry] of Object.entries(raw)) {
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
    const day = {};
    for (const [id, done] of Object.entries(entry)) {
      if (done === true) day[id] = true;
    }
    if (Object.keys(day).length) out[dateKey] = day;
  }
  return out;
}

function readSlots(raw) {
  if (!Array.isArray(raw)) return null;
  const out = [];
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue;
    const id = typeof item.id === 'string' ? item.id.trim() : '';
    if (!id) continue;
    out.push({ id, name: String(item.name ?? '').trim() });
  }
  return out;
}

function nextIdStart(data, slots, checks) {
  let max = Number.isInteger(data?.nextId) && data.nextId > 0 ? data.nextId - 1 : 0;
  const bump = (id) => {
    const m = /^h(\d+)$/.exec(id);
    if (m) max = Math.max(max, Number(m[1]));
  };
  for (const s of slots ?? []) bump(s.id);
  for (const entry of Object.values(checks)) {
    for (const id of Object.keys(entry)) bump(id);
  }
  return max + 1;
}

// Settings.svelte는 목록 항목에 고유 ID를 붙이지 않고 제자리에서 이름만 바꾼다.
// 이전 슬롯 목록(slots)과 대조해 이름 변경·순서 변경·삭제에서도 체크 기록을 유지한다.
function reconcile(rawNames, data) {
  let checks = readChecks(data?.checks);
  const prevSlots = readSlots(data?.slots);
  let nextId = nextIdStart(data, prevSlots, checks);
  const makeId = () => `h${nextId++}`;

  if (!prevSlots) {
    const slots = rawNames.map((name) => ({ id: makeId(), name }));
    // 이전 버전(이름 키) 데이터 마이그레이션
    const byName = new Map();
    for (const s of slots) {
      if (s.name && !byName.has(s.name)) byName.set(s.name, s.id);
    }
    const migrated = {};
    for (const [dateKey, entry] of Object.entries(checks)) {
      const day = {};
      for (const [key, done] of Object.entries(entry)) {
        if (done !== true) continue;
        day[byName.get(key) ?? key] = true;
      }
      if (Object.keys(day).length) migrated[dateKey] = day;
    }
    checks = pruneChecks(migrated, new Set(slots.map((s) => s.id))).checks;
    return { checks, slots, nextId, changed: true };
  }

  const slots = new Array(rawNames.length).fill(null);
  const used = new Set();

  for (let i = 0; i < Math.min(prevSlots.length, rawNames.length); i++) {
    if (prevSlots[i].name === rawNames[i]) {
      slots[i] = { id: prevSlots[i].id, name: rawNames[i] };
      used.add(i);
    }
  }
  for (let i = 0; i < rawNames.length; i++) {
    if (slots[i] || !rawNames[i]) continue;
    const j = prevSlots.findIndex((s, idx) => !used.has(idx) && s.name === rawNames[i]);
    if (j !== -1) {
      slots[i] = { id: prevSlots[j].id, name: rawNames[i] };
      used.add(j);
    }
  }
  if (prevSlots.length === rawNames.length) {
    for (let i = 0; i < rawNames.length; i++) {
      if (!slots[i] && !used.has(i)) {
        slots[i] = { id: prevSlots[i].id, name: rawNames[i] };
        used.add(i);
      }
    }
  }
  for (let i = 0; i < rawNames.length; i++) {
    if (!slots[i]) slots[i] = { id: makeId(), name: rawNames[i] };
  }

  const activeIds = new Set(slots.map((s) => s.id));
  const { checks: prunedChecks, pruned } = pruneChecks(checks, activeIds);
  checks = prunedChecks;

  const changed =
    pruned ||
    prevSlots.length !== slots.length ||
    slots.some((s, i) => prevSlots[i].id !== s.id || prevSlots[i].name !== s.name);
  return { checks, slots, nextId, changed };
}

function isDone(checks, dateKey, id) {
  return Object.hasOwn(checks, dateKey) && Object.hasOwn(checks[dateKey], id) && checks[dateKey][id] === true;
}

function toggleCheck(checks, dateKey, id) {
  const next = { ...checks };
  const day = Object.hasOwn(checks, dateKey) ? { ...checks[dateKey] } : {};
  if (Object.hasOwn(day, id) && day[id] === true) delete day[id];
  else day[id] = true;
  if (Object.keys(day).length) next[dateKey] = day;
  else delete next[dateKey];
  return next;
}

function weekDays(now, start) {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const offset = (today.getDay() - start + 7) % 7;
  const days = [];
  for (let i = 0; i < 7; i++) {
    const d = new Date(today.getFullYear(), today.getMonth(), today.getDate() - offset + i);
    const y = d.getFullYear();
    const m = String(d.getMonth() + 1).padStart(2, '0');
    const day = String(d.getDate()).padStart(2, '0');
    days.push({
      key: `${y}-${m}-${day}`,
      month: d.getMonth() + 1,
      date: d.getDate(),
      dow: d.getDay(),
      today: i === offset,
    });
  }
  return days;
}

export default {
  kind: 'habit',
  label: '습관 체크',
  note: '매일 실천할 습관을 이번 주 표로 체크해요.',
  defaults: {
    weekStart: '1',
    habits: [{ name: '물 마시기' }, { name: '운동' }, { name: '독서' }],
  },
  fields: [
    {
      key: 'habits',
      label: '습관',
      type: 'list',
      addLabel: '습관 추가',
      item: [{ key: 'name', label: '습관 이름', type: 'text', placeholder: '예: 물 마시기', default: '' }],
    },
    {
      key: 'weekStart',
      label: '한 주의 시작',
      type: 'select',
      options: [
        ['1', '월요일'],
        ['0', '일요일'],
      ],
    },
  ],
  css: `
    .k-habit { display: flex; flex-direction: column; padding: 5.5cqmin 6.5cqmin; gap: 2.4cqmin; overflow: hidden; }
    .k-habit .head { display: flex; align-items: baseline; justify-content: space-between; gap: 2cqmin; font-size: 6.6cqmin; font-weight: 600; }
    .k-habit .head span { font-size: 4.8cqmin; font-weight: 400; color: var(--muted); font-variant-numeric: tabular-nums; }
    .k-habit .head b { color: var(--accent); font-weight: 600; }
    .k-habit .board { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; }
    .k-habit .row { display: grid; grid-template-columns: minmax(22cqw, 1.5fr) repeat(7, minmax(0, 1fr)); align-items: center; gap: 1.2cqmin; }
    .k-habit .days {
      position: sticky; top: 0; z-index: 1;
      background: rgba(18, 20, 26, 0.24); backdrop-filter: blur(14px);
      border-bottom: 1px solid var(--line); border-radius: 2.4cqmin 2.4cqmin 0 0; padding: 0.6cqmin 0 1.4cqmin;
    }
    .k-habit .range { font-size: 4cqmin; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; padding-left: 0.8cqmin; }
    .k-habit .day { display: flex; flex-direction: column; align-items: center; gap: 0.4cqmin; padding: 0.8cqmin 0; border-radius: 2cqmin; font-variant-numeric: tabular-nums; }
    .k-habit .day .dow { font-size: 4cqmin; color: var(--muted); line-height: 1.1; }
    .k-habit .day .num { font-size: 4.4cqmin; line-height: 1.1; }
    .k-habit .day.sun .dow, .k-habit .day.sun .num { color: var(--danger); }
    .k-habit .day.today { background: color-mix(in srgb, var(--accent) 18%, transparent); }
    .k-habit .day.today .dow, .k-habit .day.today .num { color: var(--accent); font-weight: 700; }
    .k-habit .item { padding: 1.5cqmin 0; border-bottom: 1px solid rgba(255, 255, 255, 0.08); }
    .k-habit .item:last-child { border-bottom: 0; }
    .k-habit .name { font-size: 5cqmin; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; padding: 0 1cqmin 0 0.8cqmin; }
    .k-habit .cell {
      width: min(100%, 7.6cqmin); aspect-ratio: 1; margin: 0 auto; padding: 0;
      display: flex; align-items: center; justify-content: center;
      background: rgba(255, 255, 255, 0.08); border: 1px solid var(--line); border-radius: 2.4cqmin;
      cursor: pointer; font-size: 4.6cqmin; line-height: 1; color: transparent;
      transition: background 0.15s, border-color 0.15s, box-shadow 0.15s;
    }
    .k-habit .cell:hover { background: rgba(255, 255, 255, 0.15); border-color: color-mix(in srgb, var(--accent) 70%, transparent); }
    .k-habit .cell.today {
      border-color: color-mix(in srgb, var(--accent) 60%, transparent);
      background: color-mix(in srgb, var(--accent) 14%, rgba(255, 255, 255, 0.06));
    }
    .k-habit .cell.done {
      background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 700;
      box-shadow: 0 0 12px color-mix(in srgb, var(--accent) 50%, transparent);
    }
    .k-habit .empty { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--muted); font-size: 5.6cqmin; line-height: 1.5; }
  `,
  mount(root, ctx) {
    const start = Number(ctx.options.weekStart) === 0 ? 0 : 1;
    const rawHabits = Array.isArray(ctx.options.habits) ? ctx.options.habits : [];
    const rawNames = rawHabits.map((item) => String(typeof item === 'string' ? item : item?.name ?? '').trim());
    const state = reconcile(rawNames, ctx.data);
    let checks = state.checks;
    const { slots, nextId } = state;
    const activeIds = new Set(slots.map((s) => s.id));
    const save = () => {
      checks = pruneChecks(checks, activeIds).checks;
      ctx.saveData({ checks, slots, nextId });
    };
    if (state.changed) save();

    const habits = slots.filter((s) => s.name);
    if (!habits.length) {
      const empty = document.createElement('div');
      empty.className = 'empty';
      empty.textContent = '설정에서 습관을 추가해 주세요.';
      root.replaceChildren(empty);
      return () => {};
    }

    let shown = '';
    let boardEl = null;

    function draw() {
      const prevScroll = boardEl?.scrollTop ?? 0;
      const now = new Date();
      shown = now.toDateString();
      const days = weekDays(now, start);
      const todayKey = days.find((d) => d.today).key;

      const head = document.createElement('div');
      head.className = 'head';
      head.append('습관 체크');
      const summary = document.createElement('span');
      summary.append('오늘 ');
      const doneNum = document.createElement('b');
      summary.append(doneNum, `/${habits.length}`);
      head.append(summary);

      const updateSummary = () => {
        doneNum.textContent = String(habits.filter((h) => isDone(checks, todayKey, h.id)).length);
      };
      updateSummary();

      const board = document.createElement('div');
      board.className = 'board';

      const daysRow = document.createElement('div');
      daysRow.className = 'row days';
      const range = document.createElement('div');
      range.className = 'range';
      range.textContent = `${days[0].month}.${days[0].date}–${days[6].month}.${days[6].date}`;
      daysRow.append(range);
      for (const d of days) {
        const col = document.createElement('div');
        col.className = ['day', d.dow === 0 ? 'sun' : '', d.today ? 'today' : ''].join(' ').trim();
        const dow = document.createElement('span');
        dow.className = 'dow';
        dow.textContent = DAYS[d.dow];
        const num = document.createElement('span');
        num.className = 'num';
        num.textContent = String(d.date);
        col.append(dow, num);
        daysRow.append(col);
      }
      board.append(daysRow);

      for (const habit of habits) {
        const row = document.createElement('div');
        row.className = 'row item';
        const name = document.createElement('div');
        name.className = 'name';
        name.textContent = habit.name;
        name.title = habit.name;
        row.append(name);
        for (const d of days) {
          const btn = document.createElement('button');
          const syncBtn = (checked) => {
            btn.className = ['cell', d.today ? 'today' : '', checked ? 'done' : ''].join(' ').trim();
            btn.textContent = checked ? '✓' : '';
            btn.setAttribute('aria-pressed', String(checked));
          };
          syncBtn(isDone(checks, d.key, habit.id));
          btn.setAttribute('aria-label', `${habit.name} ${d.month}월 ${d.date}일`);
          btn.addEventListener('click', () => {
            checks = toggleCheck(checks, d.key, habit.id);
            save();
            syncBtn(isDone(checks, d.key, habit.id));
            if (d.today) updateSummary();
          });
          row.append(btn);
        }
        board.append(row);
      }

      boardEl = board;
      root.replaceChildren(head, board);
      if (prevScroll) board.scrollTop = prevScroll;
    }

    draw();
    const timer = setInterval(() => {
      if (!ctx.isPaused() && new Date().toDateString() !== shown) draw();
    }, 30000);
    const unsubPause = ctx.onPauseChange?.((paused) => {
      if (!paused && new Date().toDateString() !== shown) draw();
    });
    return () => {
      clearInterval(timer);
      unsubPause?.();
    };
  },
};
