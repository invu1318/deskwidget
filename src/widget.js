// 앱이 직접 그리는 위젯(사진·동영상, 슬라이드쇼, 시계, 메모) 페이지.
// 로컬 파일은 asset 프로토콜로, URL은 그대로 표시한다. mp4/webm은 소리 없이 반복 재생한다.
import { invoke, convertFileSrc } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { createSaver } from './saver.js';
import { kinds, optionsOf } from './widgets/index.js';

const id = new URLSearchParams(location.search).get('id');
const $ = (name) => document.getElementById(name);
const img = $('img');
const video = $('video');
const still = $('still');
const clock = $('clock');
const memo = $('memo');
const panel = $('panel');
const statusEl = $('status');
const statusText = $('status-text');
const saveError = $('save-error');
const VIDEO_EXT = /\.(mp4|webm)$/i;
const toSrc = (source) => (/^https?:\/\//i.test(source) ? source : convertFileSrc(source));

let loaded = '';
let activeKind = '';
let remotePaused = false;
let remotePauseSynced = false;
let widgetVisible = true;
let paused = Boolean(document.hidden);
let slides = [];
let slideIndex = 0;
let slideTimer = 0;
let fadeTimer = 0;
let clockTimer = 0;
let fetchSeq = 0;
let contentSeq = 0;
let imgToken = 0;
let unmountPanel = null;
const pauseListeners = new Set();
const flushListeners = new Set();
// 앱이 이 페이지에 매긴 번호. 새로 고침하면 커져서, 앞 페이지의 늦은 저장이 새 페이지의 저장을 덮지 못한다.
let page = 0;
const opened = invoke('open_page').then((number) => {
  page = number;
});
// 메모와 패널 위젯의 내용은 이 페이지가 주인이다. 페이지 하나가 위젯 하나라 저장할 내용도 한 가지다.
const saver = createSaver((command, args) => invoke(command, { ...args, page }), {
  onSaved: () => hideSaveError(),
  onFailed: () => showSaveError(),
});
// 패널 위젯의 내용은 처음 한 번만 앱에서 받아 온다.
let panelData;

function show(element) {
  for (const each of [img, video, still, clock, memo, panel, statusEl]) each.hidden = each !== element;
}

function showStatus(message) {
  statusText.textContent = message;
  show(statusEl);
}

function clearStatus() {
  statusEl.hidden = true;
  statusText.textContent = '';
}

function clearFade() {
  clearTimeout(fadeTimer);
  fadeTimer = 0;
  img.classList.remove('fade');
}

function freezeStill() {
  if (img.hidden || !img.naturalWidth || !img.naturalHeight) return;
  still.width = img.naturalWidth;
  still.height = img.naturalHeight;
  still.getContext('2d').drawImage(img, 0, 0);
  show(still);
}

function notifyPauseListeners(on) {
  for (const fn of [...pauseListeners]) {
    try {
      fn(on);
    } catch {
      // 한 리스너의 오류가 다른 위젯 정지 처리를 막지 않게 한다.
    }
  }
}

function applyPauseEffects(on) {
  if (on) clearFade();
  if (!video.hidden) {
    if (on) video.pause();
    else if (video.getAttribute('src')) video.play().catch(() => {});
  } else if (on && !img.hidden && img.naturalWidth) {
    freezeStill();
  } else if (!on && !still.hidden) {
    show(img);
  } else if (!on && !clock.hidden) {
    tick();
  }
}

function syncPaused() {
  const next = remotePaused || !widgetVisible || document.hidden;
  if (next === paused) return;
  paused = next;
  applyPauseEffects(paused);
  notifyPauseListeners(paused);
}

function unmountCurrentPanel() {
  unmountPanel?.();
  unmountPanel = null;
  pauseListeners.clear();
  flushListeners.clear();
}

function mountPanel(kind, widget) {
  if (kind.css && !$(`css-${kind.kind}`)) {
    const style = document.createElement('style');
    style.id = `css-${kind.kind}`;
    style.textContent = kind.css;
    document.head.append(style);
  }
  if (panelData === undefined) panelData = widget.data ?? null;
  panel.className = `k-${kind.kind}`;
  panel.replaceChildren();
  show(panel);
  pauseListeners.clear();
  unmountPanel =
    kind.mount(panel, {
      widget,
      options: optionsOf(widget),
      data: panelData,
      saveData(data) {
        panelData = data;
        return saver.save('set_widget_data', { id, data });
      },
      onFlush(fn) {
        flushListeners.add(fn);
      },
      isPaused: () => paused,
      onPauseChange(fn) {
        if (typeof fn !== 'function') return () => {};
        pauseListeners.add(fn);
        return () => pauseListeners.delete(fn);
      },
    }) ?? null;
}

function tick(force = false) {
  if (paused && !force) return;
  const now = new Date();
  const two = (n) => String(n).padStart(2, '0');
  $('time').textContent = `${two(now.getHours())}:${two(now.getMinutes())}`;
  $('sec').textContent = two(now.getSeconds());
  $('date').textContent = now.toLocaleDateString('ko-KR', { month: 'long', day: 'numeric', weekday: 'long' });
}

function handleImageReady() {
  img.classList.remove('fade');
  if (activeKind !== 'image' && activeKind !== 'slideshow') return;
  if (!img.naturalWidth) {
    showStatus('이미지를 불러오지 못했어요');
    return;
  }
  clearStatus();
  if (paused) {
    show(img);
    freezeStill();
  } else {
    show(img);
  }
}

function handleImageError() {
  img.classList.remove('fade');
  if ((activeKind === 'image' || activeKind === 'slideshow') && img.getAttribute('src')) {
    showStatus('이미지를 불러오지 못했어요');
  }
}

function setImageSrc(src) {
  const token = ++imgToken;
  const same = img.getAttribute('src') === src || img.src === src;
  if (!same) img.src = src;
  if (img.complete) {
    // 캐시된 이미지나 같은 주소는 load 이벤트가 안 올 수 있어 즉시 상태를 반영한다.
    queueMicrotask(() => {
      if (token !== imgToken) return;
      if (img.naturalWidth > 0) handleImageReady();
      else handleImageError();
    });
  }
}

img.addEventListener('load', handleImageReady);
img.addEventListener('error', handleImageError);

function nextSlide() {
  if (paused || slides.length < 2) return;
  slideIndex = (slideIndex + 1) % slides.length;
  clearFade();
  // 흐려진 뒤에 사진을 바꾸고, 새 사진이 준비되면 다시 나타나게 한다.
  img.classList.add('fade');
  const nextSrc = convertFileSrc(slides[slideIndex]);
  fadeTimer = setTimeout(() => {
    fadeTimer = 0;
    if (paused || activeKind !== 'slideshow') {
      img.classList.remove('fade');
      return;
    }
    setImageSrc(nextSrc);
  }, 450);
}

let saveErrorTimer = 0;

function hideSaveError() {
  clearTimeout(saveErrorTimer);
  saveErrorTimer = 0;
  saveError.hidden = true;
}

function showSaveError() {
  saveError.hidden = false;
  clearTimeout(saveErrorTimer);
  saveErrorTimer = setTimeout(() => {
    saveErrorTimer = 0;
    saveError.hidden = true;
  }, 3500);
}

let memoTimer = 0;
let memoDirty = false;

function flushMemo() {
  clearTimeout(memoTimer);
  memoTimer = 0;
  if (memoDirty) {
    memoDirty = false;
    saver.save('set_memo_text', { id, text: memo.value });
  } else {
    saver.flush();
  }
}

// 아직 저장을 요청하지 않은 내용(입력 중인 메모, 패널이 미뤄 둔 동작)을 모아 저장을 요청한다.
function collectEdits() {
  for (const fn of [...flushListeners]) fn();
  flushMemo();
}

memo.addEventListener('input', () => {
  memoDirty = true;
  clearTimeout(memoTimer);
  memoTimer = setTimeout(flushMemo, 400);
});
memo.addEventListener('blur', flushMemo);

async function load() {
  const myFetch = ++fetchSeq;
  await opened;
  const widget = await invoke('get_widget', { id });
  if (myFetch !== fetchSeq || !widget) return;

  widgetVisible = Boolean(widget.visible);
  syncPaused();

  // 불투명도 같은 설정만 바뀌면 재생 중인 내용을 다시 불러오지 않는다. 메모 내용은 이 페이지가 주인이다.
  const key = JSON.stringify([widget.kind, widget.kind === 'memo' ? '' : widget.source, widget.slideSeconds, widget.options]);
  if (key === loaded) return;

  const isVideo = widget.kind === 'image' && VIDEO_EXT.test(widget.source.split(/[?#]/)[0]);
  const myContent = ++contentSeq;
  loaded = '';
  activeKind = isVideo ? 'video' : widget.kind;
  clearInterval(slideTimer);
  slideTimer = 0;
  clearInterval(clockTimer);
  clockTimer = 0;
  clearFade();
  unmountCurrentPanel();
  clearStatus();

  if (!isVideo) {
    video.removeAttribute('src');
    video.load();
    invoke('set_media_ratio', { id, ratio: null }).catch(() => {});
  }
  if ((widget.kind !== 'image' && widget.kind !== 'slideshow') || isVideo) {
    imgToken++;
    img.removeAttribute('src');
    img.classList.remove('fade');
  }

  if (kinds[widget.kind]) {
    loaded = key;
    mountPanel(kinds[widget.kind], widget);
  } else if (widget.kind === 'clock') {
    loaded = key;
    show(clock);
    tick(true);
    clockTimer = setInterval(() => tick(), 1000);
  } else if (widget.kind === 'memo') {
    loaded = key;
    show(memo);
    memo.value = widget.source;
  } else if (widget.kind === 'slideshow') {
    let list;
    try {
      list = await invoke('list_slides', { id });
    } catch {
      if (myContent !== contentSeq) return;
      loaded = key;
      slides = [];
      imgToken++;
      img.removeAttribute('src');
      showStatus('폴더에서 사진을 불러오지 못했어요');
      return;
    }
    if (myContent !== contentSeq) return;
    loaded = key;
    slides = Array.isArray(list) ? list : [];
    slideIndex = 0;
    if (!slides.length) {
      imgToken++;
      img.removeAttribute('src');
      showStatus('폴더에 표시할 사진이 없어요');
      return;
    }
    show(img);
    setImageSrc(convertFileSrc(slides[0]));
    const intervalMs = Math.max(1, Number(widget.slideSeconds) || 1) * 1000;
    slideTimer = setInterval(nextSlide, intervalMs);
  } else if (isVideo) {
    loaded = key;
    if (!widget.source?.trim()) {
      showStatus('동영상을 재생하지 못했어요');
      return;
    }
    show(video);
    video.src = toSrc(widget.source);
    if (paused) video.pause();
    else video.play().catch(() => {});
  } else {
    loaded = key;
    if (!widget.source?.trim()) {
      imgToken++;
      img.removeAttribute('src');
      showStatus('이미지를 불러오지 못했어요');
      return;
    }
    show(img);
    setImageSrc(toSrc(widget.source));
  }
}

// 동영상 요소를 창 안에 들어가는 영상 비율 그대로의 크기로 맞춰, 검은 여백이 생기지 않게 한다.
function fitVideo() {
  if (video.hidden || !video.videoWidth || !video.videoHeight) return;
  const scale = Math.min(innerWidth / video.videoWidth, innerHeight / video.videoHeight);
  video.style.width = `${Math.floor(video.videoWidth * scale)}px`;
  video.style.height = `${Math.floor(video.videoHeight * scale)}px`;
}
video.addEventListener('loadedmetadata', () => {
  if (activeKind !== 'video' || !video.getAttribute('src')) return;
  fitVideo();
  // 앱이 위젯 창을 영상 비율에 맞춰 여백(검게 칠해짐)을 없앤다.
  invoke('set_media_ratio', { id, ratio: video.videoWidth / video.videoHeight }).catch(() => {});
});
video.addEventListener('loadeddata', () => {
  if (activeKind !== 'video' || !video.getAttribute('src')) return;
  clearStatus();
  show(video);
  fitVideo();
  if (paused) video.pause();
});
video.addEventListener('play', () => {
  if (paused) video.pause();
});
video.addEventListener('error', () => {
  if (activeKind === 'video' && video.getAttribute('src')) {
    showStatus('동영상을 재생하지 못했어요');
  }
});
addEventListener('resize', fitVideo);

document.addEventListener('contextmenu', (event) => {
  event.preventDefault();
  invoke('show_widget_menu', { id });
});

document.addEventListener('visibilitychange', () => {
  if (document.hidden) flushMemo();
  syncPaused();
});

addEventListener('pagehide', () => {
  collectEdits();
  saver.sendNow();
  clearInterval(slideTimer);
  slideTimer = 0;
  clearInterval(clockTimer);
  clockTimer = 0;
  clearFade();
  hideSaveError();
  unmountCurrentPanel();
});

// 남은 내용이 모두 저장됐는지 돌려준다.
async function saveAll() {
  let saved;
  do {
    collectEdits();
    saved = await saver.flush();
  } while (saved && memoDirty);
  return saved;
}

// 앱이 끝나거나 업데이트되기 전에 Rust 쪽이 부른다. 더 고치지 못하게 잠그고, 남은 내용을 저장한 결과를 알린다.
// 끝내지 않기로 하면 Rust 쪽이 잠금을 푼다.
window.__deskwidgetFlush = (token) => {
  // 고치던 입력 칸은 포커스를 잃을 때 내용을 확정한다.
  document.activeElement?.blur();
  document.body.inert = true;
  saveAll()
    .catch(() => false)
    .then((saved) => invoke('edits_flushed', { token, saved }));
};

listen('playback-paused', (event) => {
  remotePauseSynced = true;
  remotePaused = Boolean(event.payload);
  syncPaused();
});
invoke('get_playback_paused')
  .catch(() => false)
  .then((on) => {
    if (remotePauseSynced) return;
    remotePaused = Boolean(on);
    syncPaused();
  });

listen('widget-updated', (event) => {
  if (event.payload === id) load();
});
load();
