import { invoke } from '@tauri-apps/api/core';
import { ago } from '../ago.js';

const REFRESH_MS = 30 * 60 * 1000;
// 부팅 직후처럼 네트워크가 아직 없을 때는 30분을 기다리지 않고 다시 시도한다.
const RETRY_MS = 2 * 60 * 1000;
const TICK_MS = 60 * 1000;
const PER_FEED = 20;
const TOTAL = 60;

// 피드가 선언한 글자 코드로 푼다. 선언이 없거나 모르는 코드면 UTF-8로 본다.
function decode(buffer) {
  const bytes = new Uint8Array(buffer);
  const head = new TextDecoder('latin1').decode(bytes.subarray(0, 200));
  const label = /<\?xml[^>]*?\sencoding\s*=\s*["']([^"']+)["']/i.exec(head)?.[1];
  try {
    return new TextDecoder(label ?? 'utf-8').decode(bytes);
  } catch {
    return new TextDecoder().decode(bytes);
  }
}

// 제목에 섞인 HTML 문자(&amp; 등)와 태그를 걷어 글자만 남긴다. DOMParser 문서는 스크립트나 이미지를 불러오지 않는다.
const plain = (s) => (new DOMParser().parseFromString(s, 'text/html').documentElement.textContent ?? '').replace(/\s+/g, ' ').trim();

const childText = (el, name) => {
  for (const c of el.children) if (c.localName === name) return c.textContent.trim();
  return '';
};

// http/https만 남긴다. 상대 주소는 피드 주소를 기준으로 푼다.
function safeLink(href, base) {
  try {
    const u = new URL(href, base);
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.href : '';
  } catch {
    return '';
  }
}

// RSS의 <link>는 글자이고, Atom의 <link>는 href 속성이다.
function linkOf(el, base) {
  for (const c of el.children) {
    if (c.localName !== 'link') continue;
    const href = c.getAttribute('href');
    if (href !== null) {
      const rel = c.getAttribute('rel');
      if (!rel || rel === 'alternate') return safeLink(href, base);
    } else if (c.textContent.trim()) {
      return safeLink(c.textContent.trim(), base);
    }
  }
  return '';
}

function timeOf(el) {
  for (const name of ['pubDate', 'published', 'updated', 'date']) {
    const t = Date.parse(childText(el, name));
    if (!Number.isNaN(t)) return t;
  }
  return 0;
}

// RSS 2.0(.rdf 포함)과 Atom을 읽는다.
function parseFeed(xml, url) {
  const doc = new DOMParser().parseFromString(xml, 'text/xml');
  const root = doc.documentElement;
  if (doc.getElementsByTagName('parsererror').length || !['rss', 'feed', 'RDF'].includes(root.localName)) throw new Error('feed');
  const head = doc.getElementsByTagNameNS('*', 'channel')[0] ?? root;
  const entries = [...doc.getElementsByTagNameNS('*', 'item'), ...doc.getElementsByTagNameNS('*', 'entry')];
  const items = entries
    .map((el) => ({ title: plain(childText(el, 'title')), link: linkOf(el, url), time: timeOf(el) }))
    .filter((item) => item.title)
    .sort((a, b) => b.time - a.time)
    .slice(0, PER_FEED);
  return { title: plain(childText(head, 'title')) || new URL(url).hostname, items };
}

async function loadFeed(url) {
  return parseFeed(decode(await invoke('fetch_feed', { url })), url);
}

export default {
  kind: 'news',
  label: '뉴스',
  note: '등록한 RSS·Atom 피드의 최신 글을 한데 모아 보여줘요.',
  defaults: { feeds: [{ url: 'https://www.yna.co.kr/rss/news.xml' }, { url: 'https://feeds.bbci.co.uk/news/world/rss.xml' }] },
  fields: [
    {
      key: 'feeds',
      label: '피드',
      type: 'list',
      addLabel: '피드 추가',
      item: [{ key: 'url', label: '주소', type: 'text', placeholder: 'https://example.com/rss.xml', hint: 'RSS 또는 Atom 피드 주소 (http, https)' }],
    },
  ],
  css: `
    .k-news { display: flex; flex-direction: column; overflow: hidden; }
    .k-news .list { flex: 1; min-height: 0; overflow-y: auto; padding: 3cqmin 3.5cqmin; display: flex; flex-direction: column; gap: 0.8cqmin; scrollbar-width: thin; scrollbar-color: rgba(255, 255, 255, 0.20) transparent; }
    .k-news .item { display: block; width: 100%; border: 0; border-radius: 3.2cqmin; background: none; padding: 2.4cqmin 3cqmin; text-align: left; font-size: 5cqmin; line-height: 1.38; transition: background 0.15s; }
    .k-news button.item { cursor: pointer; }
    .k-news button.item:hover { background: var(--raised); }
    .k-news .headline { display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; font-weight: 500; }
    .k-news .meta { margin-top: 0.9cqmin; display: flex; gap: 1.5cqmin; font-size: 3.9cqmin; color: var(--muted); }
    .k-news .meta .source { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .k-news .meta .when { flex: none; font-variant-numeric: tabular-nums; }
    .k-news .meta .when:not(:empty)::before { content: '· '; }
    .k-news .item.fail .meta { color: var(--danger); }
    .k-news .note { flex: none; padding: 1.8cqmin 4.5cqmin; font-size: 3.8cqmin; color: var(--danger); border-top: 1px solid var(--line); }
    .k-news .msg { flex: 1; display: flex; align-items: center; justify-content: center; text-align: center; color: var(--muted); font-size: 5.6cqmin; line-height: 1.5; padding: 0 6cqmin; white-space: pre-line; }
  `,
  mount(root, ctx) {
    const urls = [...new Set((ctx.options.feeds ?? []).map((f) => String(f?.url ?? '').trim()).filter(Boolean))];
    if (!urls.length) {
      const msg = document.createElement('div');
      msg.className = 'msg';
      msg.textContent = '설정에서 뉴스 피드 주소를 추가해 보세요.';
      root.replaceChildren(msg);
      return () => {};
    }

    let alive = true;
    let busy = false;
    let failed = 0;
    // 저장해 둔 피드별 결과. 새로 받지 못한 피드는 이전 결과를 그대로 쓴다.
    let cache = {
      feeds: Object.fromEntries(urls.filter((u) => ctx.data?.feeds?.[u]).map((u) => [u, ctx.data.feeds[u]])),
      at: Number(ctx.data?.at) || 0,
    };
    let nextAt = urls.every((u) => cache.feeds[u]) ? cache.at + REFRESH_MS : 0;
    let list = null;

    function message(text) {
      const msg = document.createElement('div');
      msg.className = 'msg';
      msg.textContent = text;
      root.replaceChildren(msg);
      list = null;
    }

    function updateTimes() {
      for (const el of root.querySelectorAll('.when[data-time]')) el.textContent = ago(Number(el.dataset.time));
    }

    function draw() {
      const items = Object.values(cache.feeds)
        .flatMap((feed) => feed.items.map((item) => ({ ...item, source: feed.title })))
        .sort((a, b) => b.time - a.time)
        .slice(0, TOTAL);
      if (!items.length) return message(failed ? '뉴스를 불러오지 못했어요.\n인터넷 연결과 피드 주소를 확인해 주세요.' : '표시할 글이 없어요.');
      const top = list?.scrollTop ?? 0;
      list = document.createElement('div');
      list.className = 'list';
      list.append(...items.map(row));
      root.replaceChildren(list);
      if (failed) {
        const note = document.createElement('div');
        note.className = 'note';
        note.textContent = `피드 ${failed}개를 불러오지 못했어요`;
        root.append(note);
      }
      list.scrollTop = top;
      updateTimes();
    }

    function row(item) {
      const el = document.createElement(item.link ? 'button' : 'div');
      el.className = 'item';
      el.innerHTML = '<div class="headline"></div><div class="meta"><span class="source"></span><span class="when"></span></div>';
      el.querySelector('.headline').textContent = item.title;
      el.querySelector('.source').textContent = item.source;
      if (item.time) el.querySelector('.when').dataset.time = item.time;
      if (item.link) {
        el.title = item.link;
        el.addEventListener('click', async () => {
          try {
            await invoke('open_url', { url: item.link });
          } catch {
            if (!alive) return;
            const source = el.querySelector('.source');
            el.classList.add('fail');
            source.textContent = '열 수 없어요';
            setTimeout(() => {
              el.classList.remove('fail');
              source.textContent = item.source;
            }, 2500);
          }
        });
      }
      return el;
    }

    async function refresh() {
      if (busy || !alive) return;
      busy = true;
      try {
        const results = await Promise.allSettled(urls.map(loadFeed));
        if (!alive) return;
        const feeds = { ...cache.feeds };
        failed = 0;
        results.forEach((r, i) => {
          if (r.status === 'fulfilled') feeds[urls[i]] = r.value;
          else failed++;
        });
        if (failed < urls.length) {
          cache = { feeds, at: Date.now() };
          ctx.saveData(cache);
        }
        nextAt = Date.now() + (failed === urls.length ? RETRY_MS : REFRESH_MS);
        draw();
      } finally {
        busy = false;
      }
    }

    if (Object.keys(cache.feeds).length) draw();
    else message('불러오는 중…');
    const timer = setInterval(() => {
      if (ctx.isPaused()) return;
      if (Date.now() >= nextAt) refresh();
      else updateTimes();
    }, TICK_MS);
    if (Date.now() >= nextAt) refresh();
    return () => {
      alive = false;
      clearInterval(timer);
    };
  },
};
