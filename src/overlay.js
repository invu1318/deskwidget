// 편집 모드 오버레이: 이 창을 끌거나 크기를 바꾸면 Rust 쪽에서 위젯 창이 따라온다.
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';

const id = new URLSearchParams(location.search).get('id');
const win = getCurrentWindow();
let locked = false;
let radius = 0;

// 위젯의 모서리 반지름은 물리 픽셀이라 배율에 맞춰 CSS 픽셀로 바꾼다. 배율이 바뀌면 다시 맞춘다.
function applyRadius() {
  document.documentElement.style.setProperty('--r', `${radius / devicePixelRatio}px`);
}

function watchScale() {
  matchMedia(`(resolution: ${devicePixelRatio}dppx)`).addEventListener('change', () => {
    applyRadius();
    watchScale();
  }, { once: true });
}

async function load() {
  const widget = await invoke('get_widget', { id });
  if (!widget) return;
  radius = widget.radius;
  applyRadius();
  locked = widget.locked;
  document.body.classList.toggle('locked', locked);
  document.getElementById('name').textContent = (locked ? '🔒 ' : '') + widget.name;
}

document.getElementById('frame').addEventListener('mousedown', (event) => {
  if (event.button === 0 && !locked && !event.target.dataset.dir) win.startDragging();
});

for (const handle of document.querySelectorAll('[data-dir]')) {
  handle.addEventListener('mousedown', (event) => {
    if (event.button !== 0 || locked) return;
    event.stopPropagation();
    win.startResizeDragging(handle.dataset.dir);
  });
}

document.addEventListener('contextmenu', (event) => {
  event.preventDefault();
  invoke('show_widget_menu', { id });
});

listen('widget-updated', (event) => {
  if (event.payload === id) load();
});
watchScale();
load();
