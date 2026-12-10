export async function getJson(url) {
  const res = await fetch(url, { signal: AbortSignal.timeout(15000) });
  if (!res.ok) throw new Error('http');
  return res.json();
}

export async function locate(city) {
  // 한글 지명은 '서울특별시', '수원시'처럼 행정 단위가 붙은 이름으로만 등록된 곳이 많고,
  // 짧은 이름은 같은 이름의 작은 마을이 먼저 나온다. 여러 이름으로 찾아 인구가 가장 많은 곳을 고른다.
  const names = /^[가-힣]+$/.test(city) && !/[시군도]$/.test(city) ? [city, `${city}특별시`, `${city}광역시`, `${city}시`, `${city}군`] : [city];
  const found = await Promise.allSettled(
    names.map((name) => getJson(`https://geocoding-api.open-meteo.com/v1/search?name=${encodeURIComponent(name)}&count=5&language=ko&format=json`)),
  );
  const answered = found.filter((result) => result.status === 'fulfilled').map((result) => result.value);
  if (!answered.length) throw new Error('network');
  const hit = answered.flatMap((json) => json.results ?? []).sort((a, b) => (b.population ?? 0) - (a.population ?? 0))[0];
  if (!hit) {
    // 일부 조회가 실패했다면 도시가 없는 것인지 알 수 없으므로 네트워크 오류로 본다.
    if (answered.length < names.length) throw new Error('network');
    return null;
  }
  return { name: hit.name, latitude: hit.latitude, longitude: hit.longitude };
}
