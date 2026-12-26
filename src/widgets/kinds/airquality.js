import { getJson, locate } from '../geo.js';

const REFRESH_MS = 30 * 60 * 1000;
const RETRY_STEPS = [15000, 30000, 60000, 120000, 300000];

const GRADES = [
  { key: 'good', label: '좋음' },
  { key: 'normal', label: '보통' },
  { key: 'bad', label: '나쁨' },
  { key: 'verybad', label: '매우나쁨' },
];

// 환경부 기준 (µg/m³): PM10 30/80/150, PM2.5 15/35/75
const METRICS = [
  { field: 'pm10', name: '미세먼지', code: 'PM10', limits: [30, 80, 150] },
  { field: 'pm2_5', name: '초미세먼지', code: 'PM2.5', limits: [15, 35, 75] },
];

function gradeOf(value, limits) {
  if (typeof value !== 'number' || !Number.isFinite(value)) return null;
  const n = Math.max(0, Math.round(value));
  const level = n <= limits[0] ? 0 : n <= limits[1] ? 1 : n <= limits[2] ? 2 : 3;
  return { value: n, level, ...GRADES[level] };
}

async function fetchAir({ latitude, longitude }) {
  const json = await getJson(
    `https://air-quality-api.open-meteo.com/v1/air-quality?latitude=${latitude}&longitude=${longitude}&current=pm10,pm2_5&timezone=auto`,
  );
  return { pm10: json.current?.pm10 ?? null, pm2_5: json.current?.pm2_5 ?? null };
}

export default {
  kind: 'airquality',
  label: '미세먼지',
  note: '도시의 현재 미세먼지(PM10)와 초미세먼지(PM2.5)를 보여줘요.',
  defaults: { city: '서울' },
  fields: [{ key: 'city', label: '도시', type: 'text', placeholder: '서울', hint: '도시 이름을 입력하세요.' }],
  css: `
    .k-airquality { display: flex; flex-direction: column; padding: 6cqmin 7cqmin; gap: 3.2cqmin; overflow: hidden; }
    .k-airquality .place { font-size: 6cqmin; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .k-airquality .stale { color: var(--danger); font-size: 4cqmin; }
    .k-airquality .cards { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 3cqmin; }
    .k-airquality .card {
      --g: var(--muted);
      flex: 1; min-height: 0; display: flex; flex-direction: column; justify-content: center; gap: 2cqmin;
      padding: 3.2cqmin 4.4cqmin; background: rgba(255, 255, 255, 0.07);
      border: 1px solid var(--line); border-left: 1.4cqmin solid var(--g); border-radius: 3.8cqmin;
      box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.18);
    }
    .k-airquality .g-good { --g: #7cc9ff; }
    .k-airquality .g-normal { --g: #9ef0b4; }
    .k-airquality .g-bad { --g: var(--accent); }
    .k-airquality .g-verybad { --g: #ff8a80; }
    .k-airquality .top { display: flex; align-items: center; justify-content: space-between; gap: 2cqmin; }
    .k-airquality .label { font-size: 5.4cqmin; font-weight: 500; white-space: nowrap; }
    .k-airquality .label small { color: var(--muted); font-size: 4.2cqmin; font-weight: 400; margin-left: 1.4cqmin; }
    .k-airquality .badge {
      font-size: 4.4cqmin; font-weight: 600; line-height: 1.2; padding: 0.8cqmin 2.6cqmin;
      border-radius: 99px; color: var(--g); border: 1px solid color-mix(in srgb, var(--g) 40%, transparent);
      background: color-mix(in srgb, var(--g) 18%, transparent); white-space: nowrap;
    }
    .k-airquality .mid { display: flex; align-items: baseline; justify-content: space-between; gap: 3cqmin; }
    .k-airquality .num { font-size: 13cqmin; font-weight: 200; line-height: 1; font-variant-numeric: tabular-nums; }
    .k-airquality .unit { font-size: 4.2cqmin; color: var(--muted); margin-left: 1.2cqmin; }
    .k-airquality .segs { display: grid; grid-template-columns: repeat(4, 1fr); gap: 1.2cqmin; width: 32%; max-width: 28cqmin; }
    .k-airquality .seg { height: 1.8cqmin; min-height: 4px; border-radius: 99px; background: var(--bar-bg); }
    .k-airquality .seg.on { background: var(--g); box-shadow: 0 0 8px color-mix(in srgb, var(--g) 45%, transparent); }
    .k-airquality .msg { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--muted); font-size: 5.6cqmin; line-height: 1.5; }
  `,
  mount(root, ctx) {
    const city = String(ctx.options.city ?? '').trim();
    let alive = true;
    let busy = false;
    const cached = ctx.data?.city === city ? ctx.data : null;
    const cachedGeo =
      cached?.geo && typeof cached.geo.name === 'string' && cached.geo.name && typeof cached.geo.latitude === 'number' && typeof cached.geo.longitude === 'number'
        ? cached.geo
        : null;
    let state = {
      city,
      ...(cachedGeo ? { geo: cachedGeo } : {}),
      ...(cachedGeo && cached?.air && typeof cached.air === 'object' ? { air: cached.air } : {}),
    };
    let failed = false;
    let notFound = false;
    let failCount = 0;
    let timer = 0;
    let nextAt = 0;
    let onlinePending = false;

    function message(text) {
      const msg = document.createElement('div');
      msg.className = 'msg';
      msg.textContent = text;
      root.replaceChildren(msg);
    }

    function armTimer(ms) {
      clearTimeout(timer);
      timer = setTimeout(() => {
        timer = 0;
        if (!alive) return;
        if (ctx.isPaused()) {
          armTimer(60000);
          return;
        }
        refresh();
      }, ms);
    }

    function schedule(ms) {
      nextAt = Date.now() + ms;
      armTimer(ms);
    }

    function draw() {
      const { geo, air } = state;
      if (!geo?.name || !air) return;
      const place = document.createElement('div');
      place.className = 'place';
      place.textContent = geo.name;
      if (failed) {
        const stale = document.createElement('span');
        stale.className = 'stale';
        stale.textContent = '  · 새로고침 실패';
        place.append(stale);
      }
      const cards = document.createElement('div');
      cards.className = 'cards';
      for (const m of METRICS) {
        const g = gradeOf(air[m.field], m.limits);
        const card = document.createElement('div');
        card.className = g ? `card g-${g.key}` : 'card';

        const top = document.createElement('div');
        top.className = 'top';
        const label = document.createElement('span');
        label.className = 'label';
        label.textContent = m.name;
        const code = document.createElement('small');
        code.textContent = m.code;
        label.append(code);
        const badge = document.createElement('span');
        badge.className = 'badge';
        badge.textContent = g ? g.label : '정보 없음';
        top.append(label, badge);

        const mid = document.createElement('div');
        mid.className = 'mid';
        const reading = document.createElement('div');
        const num = document.createElement('span');
        num.className = 'num';
        num.textContent = g ? String(g.value) : '—';
        const unit = document.createElement('span');
        unit.className = 'unit';
        unit.textContent = 'µg/m³';
        reading.append(num, unit);

        const segs = document.createElement('div');
        segs.className = 'segs';
        for (let i = 0; i < 4; i++) {
          const seg = document.createElement('span');
          seg.className = g && i <= g.level ? 'seg on' : 'seg';
          segs.append(seg);
        }
        mid.append(reading, segs);

        card.append(top, mid);
        cards.append(card);
      }
      root.replaceChildren(place, cards);
    }

    async function refresh() {
      if (busy || !alive) return;
      busy = true;
      clearTimeout(timer);
      timer = 0;
      try {
        if (!state.geo) {
          const geo = await locate(city);
          if (!alive) return;
          if (!geo) {
            notFound = true;
            failed = false;
            message(`'${city}'을(를) 찾을 수 없어요.\n설정에서 도시 이름을 확인해 주세요.`);
            root.firstChild.style.whiteSpace = 'pre-line';
            return;
          }
          notFound = false;
          state = { city, geo };
        }
        const air = await fetchAir(state.geo);
        if (!alive) return;
        state = { ...state, air };
        failed = false;
        failCount = 0;
        ctx.saveData(state);
        draw();
        schedule(REFRESH_MS);
      } catch {
        if (!alive) return;
        failed = true;
        const delay = Math.min(REFRESH_MS, RETRY_STEPS[Math.min(failCount, RETRY_STEPS.length - 1)]);
        failCount += 1;
        schedule(delay);
        if (state.air) draw();
        else {
          message('미세먼지 정보를 불러오지 못했어요.\n인터넷 연결을 확인해 주세요.');
          root.firstChild.style.whiteSpace = 'pre-line';
        }
      } finally {
        busy = false;
        if (alive && onlinePending) {
          onlinePending = false;
          if (!notFound && (failed || !state.air) && !ctx.isPaused()) refresh();
        }
      }
    }

    if (!city) {
      message('설정에서 도시를 입력해 주세요.');
      return () => {};
    }

    function onOnline() {
      if (!alive || notFound) return;
      if (failed || !state.air) {
        failCount = 0;
        nextAt = 0;
        if (busy) onlinePending = true;
        else if (!ctx.isPaused()) refresh();
      }
    }
    window.addEventListener('online', onOnline);

    const unsubPause = ctx.onPauseChange?.((paused) => {
      if (!alive || paused || notFound) return;
      if (Date.now() >= nextAt) refresh();
    });

    if (state.air) draw();
    else message('불러오는 중…');
    refresh();
    return () => {
      alive = false;
      clearTimeout(timer);
      window.removeEventListener('online', onOnline);
      unsubPause?.();
    };
  },
};
