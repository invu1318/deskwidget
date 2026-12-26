// 앱이 직접 그리는 위젯(사진·동영상, 슬라이드쇼, 시계, 메모) 페이지.
// 로컬 파일은 asset 프로토콜로, URL은 그대로 표시한다. mp4/webm은 소리 없이 반복 재생한다.
import { invoke, convertFileSrc } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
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
const memoError = $('memo-error');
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
// 패널 위젯의 내용은 이 페이지가 주인이라, 처음 한 번만 앱에서 받아 온다.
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
        return invoke('set_widget_data', { id, data });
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

let memoTimer = 0;
let memoDirty = false;
let memoErrorTimer = 0;

function hideMemoError() {
  clearTimeout(memoErrorTimer);
  memoErrorTimer = 0;
  memoError.hidden = true;
}

function showMemoError() {
  memoError.hidden = false;
  clearTimeout(memoErrorTimer);
  memoErrorTimer = setTimeout(() => {
    memoErrorTimer = 0;
    memoError.hidden = true;
  }, 3500);
}

function flushMemo() {
  clearTimeout(memoTimer);
  memoTimer = 0;
  if (!memoDirty || memo.hidden) return;
  const text = memo.value;
  memoDirty = false;
  invoke('set_memo_text', { id, text }).then(
    () => hideMemoError(),
    () => {
      if (memo.value === text) memoDirty = true;
      showMemoError();
    },
  );
}

memo.addEventListener('input', () => {
  memoDirty = true;
  clearTimeout(memoTimer);
  memoTimer = setTimeout(flushMemo, 400);
});
memo.addEventListener('blur', flushMemo);

async function load() {
  const myFetch = ++fetchSeq;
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
  if (widget.kind !== 'memo') {
    clearTimeout(memoTimer);
    memoTimer = 0;
    memoDirty = false;
    hideMemoError();
  }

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
  flushMemo();
  clearInterval(slideTimer);
  slideTimer = 0;
  clearInterval(clockTimer);
  clockTimer = 0;
  clearFade();
  hideMemoError();
  unmountCurrentPanel();
});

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
