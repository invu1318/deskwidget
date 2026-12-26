const geoCache = new Map();
const geoPending = new Map();
const GEO_CACHE_MAX = 50;

export async function getJson(url) {
  const res = await fetch(url, { signal: AbortSignal.timeout(15000) });
  if (!res.ok) throw new Error('http');
  return res.json();
}

export async function locate(city) {
  const trimmed = String(city ?? '').trim();
  if (!trimmed) return null;
  const key = trimmed.toLowerCase();
  if (geoCache.has(key)) return geoCache.get(key);
  if (geoPending.has(key)) return geoPending.get(key);

  const task = (async () => {
    // 한글 지명은 '서울특별시', '수원시'처럼 행정 단위가 붙은 이름으로만 등록된 곳이 많고,
    // 짧은 이름은 같은 이름의 작은 마을이나 산이 먼저 나온다. 행정 단위 후보에서 인구가 가장 많은 곳을 고른다.
    const names =
      /^[가-힣]+$/.test(trimmed) && !/[시군도]$/.test(trimmed)
        ? [trimmed, `${trimmed}특별시`, `${trimmed}광역시`, `${trimmed}시`, `${trimmed}군`]
        : [trimmed];
    const found = await Promise.allSettled(
      names.map((name) =>
        getJson(`https://geocoding-api.open-meteo.com/v1/search?name=${encodeURIComponent(name)}&count=5&language=ko&format=json`),
      ),
    );
    const answered = found.filter((result) => result.status === 'fulfilled').map((result) => result.value);
    if (!answered.length) throw new Error('network');
    const hit = answered
      .flatMap((json) => (Array.isArray(json?.results) ? json.results : []))
      .sort((a, b) => (b.population ?? 0) - (a.population ?? 0))[0];
    if (!hit) {
      if (answered.length < names.length) throw new Error('network');
      return null;
    }
    const place = { name: hit.name, latitude: hit.latitude, longitude: hit.longitude };
    if (geoCache.size >= GEO_CACHE_MAX) geoCache.delete(geoCache.keys().next().value);
    geoCache.set(key, place);
    return place;
  })();

  geoPending.set(key, task);
  try {
    return await task;
  } finally {
    geoPending.delete(key);
  }
}
