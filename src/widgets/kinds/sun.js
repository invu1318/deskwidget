import { getJson, locate } from '../geo.js';

const REFRESH_MS = 30 * 60 * 1000;
const RETRY_BASE_MS = 2 * 60 * 1000;
const SYNODIC_MS = 29.530588853 * 86400000;
const NEW_MOON_EPOCH = Date.UTC(2000, 0, 6, 18, 14, 0);

const MOON_PHASES = [
  ['🌑', '삭'],
  ['🌒', '초승달'],
  ['🌓', '상현달'],
  ['🌔', '차오르는 달'],
  ['🌕', '보름달'],
  ['🌖', '기우는 달'],
  ['🌗', '하현달'],
  ['🌘', '그믐달'],
];

function cityDateKey(nowMs, utcOffset) {
  if (typeof utcOffset === 'number') {
    const d = new Date(nowMs + utcOffset * 1000);
    return `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, '0')}-${String(d.getUTCDate()).padStart(2, '0')}`;
  }
  const d = new Date(nowMs);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

function moonPhase(nowMs, utcOffset) {
  let noonMs;
  if (typeof utcOffset === 'number') {
    const d = new Date(nowMs + utcOffset * 1000);
    noonMs = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), 12, 0, 0) - utcOffset * 1000;
  } else {
    const d = new Date(nowMs);
    noonMs = new Date(d.getFullYear(), d.getMonth(), d.getDate(), 12, 0, 0).getTime();
  }
  const cycle = (((noonMs - NEW_MOON_EPOCH) % SYNODIC_MS) + SYNODIC_MS) % SYNODIC_MS;
  const ratio = cycle / SYNODIC_MS;
  const [glyph, name] = MOON_PHASES[Math.floor(((ratio + 0.0625) % 1) * 8)];
  const illum = Math.round(((1 - Math.cos(ratio * 2 * Math.PI)) / 2) * 100);
  return { glyph, name, illum };
}

function parseIsoLocal(iso) {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(iso ?? '');
  if (!m) return null;
  const [, y, mo, d, h, mi] = m.map(Number);
  return { ms: Date.UTC(y, mo - 1, d, h, mi), text: `${String(h).padStart(2, '0')}:${String(mi).padStart(2, '0')}` };
}

function formatDuration(minutes) {
  if (!Number.isFinite(minutes) || minutes <= 0) return '—';
  const h = Math.floor(minutes / 60);
  const m = Math.round(minutes % 60);
  return m ? `${h}시간 ${m}분` : `${h}시간`;
}

async function fetchSun({ latitude, longitude }) {
  const json = await getJson(
    `https://api.open-meteo.com/v1/forecast?latitude=${latitude}&longitude=${longitude}&daily=sunrise,sunset&timezone=auto&forecast_days=1`,
  );
  return {
    date: json.daily?.time?.[0] ?? '',
    sunrise: json.daily?.sunrise?.[0] ?? '',
    sunset: json.daily?.sunset?.[0] ?? '',
    utcOffset: typeof json.utc_offset_seconds === 'number' ? json.utc_offset_seconds : null,
  };
}

export default {
  kind: 'sun',
  label: '일출·일몰',
  note: '오늘의 일출·일몰 시각, 낮 길이, 달의 위상을 보여줘요.',
  defaults: { city: '서울' },
  fields: [{ key: 'city', label: '도시', type: 'text', placeholder: '서울', hint: '도시 이름을 입력하세요.' }],
  css: `
    .k-sun { display: flex; flex-direction: column; padding: 6cqmin 7cqmin; gap: 3.5cqmin; overflow: hidden; }
    .k-sun .place { font-size: 6cqmin; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .k-sun .stale { color: var(--danger); font-size: 4cqmin; }
    .k-sun .solar { flex: 1; min-height: 0; display: flex; flex-direction: column; justify-content: center; gap: 3.5cqmin; }
    .k-sun .pair { display: grid; grid-template-columns: 1fr 1fr; gap: 3cqmin; }
    .k-sun .slot { display: flex; flex-direction: column; gap: 1cqmin; }
    .k-sun .slot.set { text-align: right; }
    .k-sun .cap { font-size: 4.8cqmin; color: var(--muted); }
    .k-sun .time { font-size: 13.5cqmin; font-weight: 200; line-height: 1; letter-spacing: -0.02em; font-variant-numeric: tabular-nums; }
    .k-sun .slot.rise .time { color: var(--accent); }
    .k-sun .bar { position: relative; height: 2cqmin; min-height: 4px; background: var(--bar-bg); border-radius: 99px; overflow: hidden; }
    .k-sun .fill { height: 100%; background: var(--accent); border-radius: 99px; box-shadow: 0 0 10px color-mix(in srgb, var(--accent) 45%, transparent); }
    .k-sun .len { display: flex; align-items: baseline; justify-content: space-between; font-size: 5cqmin; }
    .k-sun .len span { color: var(--muted); }
    .k-sun .len strong { font-weight: 500; font-variant-numeric: tabular-nums; }
    .k-sun .moon {
      display: flex; align-items: center; gap: 3.2cqmin;
      border-top: 1px solid var(--line); padding-top: 3.2cqmin;
    }
    .k-sun .glyph { font-size: 10.5cqmin; line-height: 1; }
    .k-sun .mname { font-size: 6cqmin; font-weight: 500; }
    .k-sun .millum { margin-left: auto; font-size: 4.8cqmin; color: var(--muted); font-variant-numeric: tabular-nums; }
    .k-sun .msg { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--muted); font-size: 5.6cqmin; line-height: 1.5; }
  `,
  mount(root, ctx) {
    const city = String(ctx.options.city ?? '').trim();
    let alive = true;
    let busy = false;
    let state = ctx.data?.city === city ? ctx.data : { city };
    let failed = false;
    let failCount = 0;
    let nextRetryAt = 0;

    function message(text) {
      const msg = document.createElement('div');
      msg.className = 'msg';
      msg.textContent = text;
      root.replaceChildren(msg);
    }

    function draw() {
      const { geo, sun } = state;
      if (!sun) return;
      const nowMs = Date.now();
      const cityToday = cityDateKey(nowMs, sun.utcOffset);
      const sameDay = Boolean(sun.date) && sun.date === cityToday;

      const place = document.createElement('div');
      place.className = 'place';
      place.textContent = geo.name;
      if (failed || !sameDay) {
        const stale = document.createElement('span');
        stale.className = 'stale';
        stale.textContent = failed ? '  · 새로고침 실패' : '  · 이전 날짜';
        place.append(stale);
      }

      const rise = parseIsoLocal(sun.sunrise);
      const set = parseIsoLocal(sun.sunset);
      const dayMin = rise && set ? (set.ms - rise.ms) / 60000 : NaN;

      const solar = document.createElement('div');
      solar.className = 'solar';

      const pair = document.createElement('div');
      pair.className = 'pair';
      const riseEl = document.createElement('div');
      riseEl.className = 'slot rise';
      riseEl.innerHTML = '<span class="cap">일출</span><span class="time"></span>';
      riseEl.querySelector('.time').textContent = rise ? rise.text : '--:--';
      const setEl = document.createElement('div');
      setEl.className = 'slot set';
      setEl.innerHTML = '<span class="cap">일몰</span><span class="time"></span>';
      setEl.querySelector('.time').textContent = set ? set.text : '--:--';
      pair.append(riseEl, setEl);

      const bar = document.createElement('div');
      bar.className = 'bar';
      const fill = document.createElement('div');
      fill.className = 'fill';
      let ratio = 0;
      if (sameDay && rise && set && set.ms > rise.ms && typeof sun.utcOffset === 'number') {
        const cityNowMs = nowMs + sun.utcOffset * 1000;
        ratio = Math.max(0, Math.min(1, (cityNowMs - rise.ms) / (set.ms - rise.ms)));
      }
      fill.style.width = `${Math.round(ratio * 100)}%`;
      bar.append(fill);

      const len = document.createElement('div');
      len.className = 'len';
      const lenCap = document.createElement('span');
      lenCap.textContent = '낮 길이';
      const lenVal = document.createElement('strong');
      lenVal.textContent = formatDuration(dayMin);
      len.append(lenCap, lenVal);

      solar.append(pair, bar, len);

      const phase = moonPhase(nowMs, sun.utcOffset);
      const moon = document.createElement('div');
      moon.className = 'moon';
      const glyph = document.createElement('span');
      glyph.className = 'glyph';
      glyph.textContent = phase.glyph;
      const mname = document.createElement('span');
      mname.className = 'mname';
      mname.textContent = phase.name;
      const millum = document.createElement('span');
      millum.className = 'millum';
      millum.textContent = `밝기 ${phase.illum}%`;
      moon.append(glyph, mname, millum);

      root.replaceChildren(place, solar, moon);
    }

    async function refresh() {
      if (busy || !alive) return;
      busy = true;
      try {
        if (!state.geo) {
          const geo = await locate(city);
          if (!alive) return;
          if (!geo) {
            message(`'${city}'을(를) 찾을 수 없어요.\n설정에서 도시 이름을 확인해 주세요.`);
            root.firstChild.style.whiteSpace = 'pre-line';
            return;
          }
          state = { city, geo };
        }
        const sun = await fetchSun(state.geo);
        if (!alive) return;
        state = { ...state, sun };
        failed = false;
        failCount = 0;
        const nowMs = Date.now();
        // 서버 시각 오차로 자정 직후 아직 어제 날짜가 내려오면 1분마다 두드리지 않고 잠시 뒤 재시도한다.
        nextRetryAt = sun.date && sun.date !== cityDateKey(nowMs, sun.utcOffset) ? nowMs + RETRY_BASE_MS : 0;
        ctx.saveData(state);
        draw();
      } catch {
        if (!alive) return;
        failed = true;
        failCount += 1;
        nextRetryAt = Date.now() + Math.min(REFRESH_MS, RETRY_BASE_MS * 2 ** Math.min(failCount - 1, 4));
        if (state.sun) draw();
        else {
          message('일출·일몰 정보를 불러오지 못했어요.\n인터넷 연결을 확인해 주세요.');
          root.firstChild.style.whiteSpace = 'pre-line';
        }
      } finally {
        busy = false;
      }
    }

    if (!city) {
      message('설정에서 도시를 입력해 주세요.');
      return () => {};
    }
    if (state.sun) draw();
    else message('불러오는 중…');
    refresh();
    const fetchTimer = setInterval(() => {
      if (!ctx.isPaused()) refresh();
    }, REFRESH_MS);
    const tickTimer = setInterval(() => {
      if (ctx.isPaused() || !state.sun) return;
      const nowMs = Date.now();
      const staleDay = !state.sun.date || state.sun.date !== cityDateKey(nowMs, state.sun.utcOffset);
      if (staleDay && !busy && nowMs >= nextRetryAt) refresh();
      draw();
    }, 60000);
    return () => {
      alive = false;
      clearInterval(fetchTimer);
      clearInterval(tickTimer);
    };
  },
};
