use crate::backdrop;
use crate::config::{self, Config, Layer, Loaded, Recovery, Widget, WidgetKind};
use crate::desktop;
use crate::timer;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::menu::CheckMenuItem;
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, Window, WindowEvent, Wry,
};

const WIDGET_PREFIX: &str = "widget-";
/// 오버레이 라벨은 `overlay-<편집세션>-<위젯id>`. 세션 번호로 라벨이 겹치지 않게 한다.
const OVERLAY_PREFIX: &str = "overlay-";

/// 배경을 지정하지 않은 웹페이지는 투명 창에서 비쳐 보이므로 브라우저 기본 배경색을 깔아준다.
/// (Canvas는 밝은 테마면 흰색, 어두운 테마면 어두운 색이라 글자색과 어긋나지 않는다.)
const WEB_BACKGROUND_SCRIPT: &str = "(function(){var t=function(e){if(!e)return true;var c=getComputedStyle(e).backgroundColor;return c==='transparent'||c==='rgba(0, 0, 0, 0)';};if(t(document.documentElement)&&t(document.body))document.documentElement.style.setProperty('background-color','Canvas');})();";

/// 페이지가 창 영역과 같은 반지름으로 모서리를 그리도록 `--r`(CSS 픽셀)을 `window.__deskwidgetRadius`(물리 픽셀)에 맞춘다.
/// 창 영역은 물리 픽셀이라, 배율이 바뀌면(모니터 이동, 배율 설정, 확대) 다시 계산한다.
const RADIUS_SCRIPT: &str = "(function(){var s=function(){document.documentElement.style.setProperty('--r',(window.__deskwidgetRadius/devicePixelRatio)+'px');};s();if(window.__deskwidgetRadiusWatch)return;window.__deskwidgetRadiusWatch=true;var w=function(){matchMedia('(resolution: '+devicePixelRatio+'dppx)').addEventListener('change',function(){s();w();},{once:true});};w();})();";

pub struct AppState {
    pub config: Mutex<Config>,
    /// 설정 파일을 쓰는 동안 잡는다. 디스크를 기다리는 동안 config는 풀어 두어야 끌기 도중의 자석 정렬이 멈추지 않는다.
    save_lock: Mutex<()>,
    /// 설정을 온전히 읽지 못했을 때의 안내. 원본을 아직 따로 남기지 못했으면, 남기기 전에는 저장하지 않는다.
    recovery: Mutex<Option<Recovery>>,
    /// 저장된 타이머 종료 시각이 기준으로 삼은 시계 차이. config를 잠근 채로만 잡는다.
    clock_offset: Mutex<i64>,
    /// `ring_timers`를 도는 스레드. 타이머를 시작하거나 멈추면 깨운다.
    pub watcher: OnceLock<Thread>,
    /// 남은 내용을 저장하라고 한 요청 번호 → (창, 저장했는지)를 받을 곳
    flushes: Mutex<HashMap<u32, mpsc::Sender<(String, bool)>>>,
    /// 위젯 → 마지막으로 반영한 저장의 순서. config를 잠근 채로만 잡는다.
    writes: Mutex<HashMap<String, WriteOrder>>,
    /// 앱을 끝내거나 업데이트를 설치하는 중이라 위젯을 잠가 두었는지. `Closing`이 바꾼다.
    closing: Mutex<bool>,
    /// 창을 만들고 없애고 숨기는 동작을 하나씩 처리한다. 잡은 쪽이 메인 스레드를 기다리므로 메인 스레드에서는 잡지 않는다.
    window_lock: Mutex<()>,
    pub edit_mode: Mutex<bool>,
    pub tray_edit: Mutex<Option<CheckMenuItem<Wry>>>,
    overlay_session: AtomicU32,
    /// 동영상 위젯의 영상 비율(가로/세로). 위젯 페이지가 영상을 읽으면 알려준다.
    media_ratio: Mutex<HashMap<String, f64>>,
    /// 단축키로 모든 위젯을 잠시 숨긴 상태. 저장하지 않는다.
    hidden_all: AtomicBool,
    /// 전체화면 앱이 떠 있는 상태.
    fullscreen_paused: AtomicBool,
    /// 위젯 페이지에 마지막으로 알린 멈춤 상태.
    announced_paused: Mutex<bool>,
    /// 위젯 창 → 저장된 위치·크기에 마지막으로 놓았을 때의 배율. 크기 변경 이벤트는 늦게 올 수 있어서
    /// (창을 만들거나 옮기는 도중의 이벤트는 쌓였다가 나중에 온다), 배율이 이 값과 달라졌을 때만
    /// Windows가 배율에 맞춰 크기를 다시 잡은 것으로 본다.
    placed: Mutex<HashMap<String, f64>>,
}

impl AppState {
    pub fn new(loaded: Loaded) -> Self {
        Self {
            config: Mutex::new(loaded.config),
            save_lock: Mutex::new(()),
            recovery: Mutex::new(loaded.recovery),
            clock_offset: Mutex::new(timer::clock_offset()),
            watcher: OnceLock::new(),
            flushes: Mutex::new(HashMap::new()),
            writes: Mutex::new(HashMap::new()),
            closing: Mutex::new(false),
            window_lock: Mutex::new(()),
            edit_mode: Mutex::new(false),
            tray_edit: Mutex::new(None),
            overlay_session: AtomicU32::new(0),
            media_ratio: Mutex::new(HashMap::new()),
            hidden_all: AtomicBool::new(false),
            fullscreen_paused: AtomicBool::new(false),
            announced_paused: Mutex::new(false),
            placed: Mutex::new(HashMap::new()),
        }
    }
}

/// 위젯 창을 편집된 영역 안에 들어가는 영상 비율 크기로 줄이고(왼쪽 위 고정), 크기가 바뀌었는지 돌려준다.
/// 동영상은 비율이 안 맞는 여백을 검게 칠하므로 여백 자체를 없앤다.
fn snap_to_ratio(app: &AppHandle, id: &str) -> bool {
    let Some(ratio) = app.state::<AppState>().media_ratio.lock().unwrap().get(id).copied() else {
        return false;
    };
    let mut size = None;
    let mut changed = false;
    modify(app, id, |w| {
        let before = (w.width, w.height);
        let (width, height) = (w.width as f64, w.height as f64);
        if width / height > ratio {
            w.width = (height * ratio).round().max(1.0) as u32;
        } else {
            w.height = (width / ratio).round().max(1.0) as u32;
        }
        changed = before != (w.width, w.height);
        size = Some((PhysicalPosition::new(w.x, w.y), PhysicalSize::new(w.width, w.height)));
    });
    if let (Some((pos, size)), Some(win)) = (size, app.get_webview_window(&widget_label(id))) {
        place_widget(&win, id, pos, size);
        if let Some(w) = find(app, id) {
            apply_shape(&win, &w);
        }
    }
    changed
}

/// 위젯 창을 이 위치·크기(물리 픽셀)에 놓고 그때의 배율을 기록한다.
/// 이 배율이 그대로인 동안 오는 크기 변경 이벤트는 배율 변경으로 받아들이지 않는다.
fn place_widget(win: &WebviewWindow, id: &str, pos: PhysicalPosition<i32>, size: PhysicalSize<u32>) {
    let (page, id) = (win.clone(), id.to_string());
    let _ = win.run_on_main_thread(move || {
        let state = page.app_handle().state::<AppState>();
        // 놓는 도중에 바로 오는 크기 변경 이벤트도 받아들이지 않게, 다 놓을 때까지는 기록을 비워 둔다.
        state.placed.lock().unwrap().remove(&id);
        if let Ok(hwnd) = page.hwnd() {
            desktop::place(hwnd.0 as isize, pos.x, pos.y, size.width as i32, size.height as i32);
        }
        if let Ok(scale) = page.scale_factor() {
            state.placed.lock().unwrap().insert(id, scale);
        }
    });
}

/// 마지막으로 놓은 뒤 위젯 창의 배율이 바뀌었는지. 바뀌었으면 지금 배율을 기록한다.
fn rescaled(app: &AppHandle, id: &str, win: &WebviewWindow) -> bool {
    let Ok(scale) = win.scale_factor() else {
        return false;
    };
    match app.state::<AppState>().placed.lock().unwrap().get_mut(id) {
        Some(placed) if *placed != scale => {
            *placed = scale;
            true
        }
        _ => false,
    }
}

pub fn widget_label(id: &str) -> String {
    format!("{WIDGET_PREFIX}{id}")
}

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{nanos:x}")
}

pub fn find(app: &AppHandle, id: &str) -> Option<Widget> {
    let state = app.state::<AppState>();
    let config = state.config.lock().unwrap();
    config.widgets.iter().find(|w| w.id == id).cloned()
}

fn modify(app: &AppHandle, id: &str, f: impl FnOnce(&mut Widget)) {
    let state = app.state::<AppState>();
    let mut config = state.config.lock().unwrap();
    if let Some(w) = config.widgets.iter_mut().find(|w| w.id == id) {
        f(w);
    }
}

pub fn is_edit_mode(app: &AppHandle) -> bool {
    *app.state::<AppState>().edit_mode.lock().unwrap()
}

/// 시계가 고쳐진 만큼 실행 중인 타이머의 종료 시각을 옮기고, 그 양(ms)을 돌려준다.
/// 종료 시각을 읽거나 저장하기 전에 부른다.
fn sync_timers(state: &AppState, config: &mut Config) -> i64 {
    let offset = timer::clock_offset();
    let delta = offset - std::mem::replace(&mut *state.clock_offset.lock().unwrap(), offset);
    if delta != 0 {
        timer::shift(&mut config.widgets, delta);
    }
    delta
}

pub fn persist(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    // 저장 순서를 잡은 뒤에 값을 읽어야 옛 값이 새 값을 덮어쓰지 않는다.
    let _saving = state.save_lock.lock().unwrap();
    let unpreserved = state.recovery.lock().unwrap().clone().filter(|r| r.unpreserved);
    if let Some(mut recovery) = unpreserved {
        config::preserve_original(app, &mut recovery)?;
        *state.recovery.lock().unwrap() = Some(recovery);
    }
    let config = {
        let mut config = state.config.lock().unwrap();
        sync_timers(&state, &mut config);
        config.clone()
    };
    config::save(app, &config)
}

fn hidden_all(app: &AppHandle) -> bool {
    app.state::<AppState>().hidden_all.load(Ordering::SeqCst)
}

fn effective_paused(app: &AppHandle) -> bool {
    app.state::<AppState>().fullscreen_paused.load(Ordering::SeqCst) || hidden_all(app)
}

/// 멈춤 상태가 달라졌을 때만 위젯 페이지에 알린다.
fn announce_paused(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut announced = state.announced_paused.lock().unwrap();
    let paused = effective_paused(app);
    if *announced != paused {
        *announced = paused;
        let _ = app.emit("playback-paused", paused);
    }
}

pub fn set_fullscreen_paused(app: &AppHandle, paused: bool) {
    app.state::<AppState>().fullscreen_paused.store(paused, Ordering::SeqCst);
    announce_paused(app);
}

/// 화면에 보이는 위젯이 하나라도 있는지.
pub fn any_showing(app: &AppHandle) -> bool {
    !hidden_all(app) && app.state::<AppState>().config.lock().unwrap().widgets.iter().any(|w| w.visible)
}

pub fn notify_changed(app: &AppHandle) {
    let _ = app.emit("widgets-changed", ());
}

fn page_script(w: &Widget) -> String {
    let mut script = format!(
        "document.documentElement.style.setProperty('opacity','{}','important');",
        w.opacity
    );
    if w.kind != WidgetKind::Web {
        script.push_str(&format!("window.__deskwidgetRadius={};{RADIUS_SCRIPT}", w.radius));
    }
    if w.kind == WidgetKind::Web {
        script.push_str(WEB_BACKGROUND_SCRIPT);
        // 자동 새로고침: 페이지가 열릴 때마다 다음 새로고침을 예약한다.
        script.push_str(&format!(
            "clearTimeout(window.__deskwidgetReload);if({minutes})window.__deskwidgetReload=setTimeout(function(){{location.reload();}},{minutes}*60000);",
            minutes = w.refresh_minutes
        ));
    }
    script
}

fn normalize_source(kind: WidgetKind, source: &str) -> Result<String, String> {
    // 시계는 소스가 없고, 메모는 내용 그대로가 소스다.
    if matches!(kind, WidgetKind::Clock | WidgetKind::Memo) || kind.panel_name().is_some() {
        return Ok(source.to_string());
    }
    // 탐색기의 '경로로 복사'는 앞뒤에 따옴표를 붙인다.
    let source = source.trim().trim_matches('"').trim();
    if source.is_empty() {
        return Err("소스를 입력하세요.".into());
    }
    let is_url = source.starts_with("http://") || source.starts_with("https://");
    match kind {
        WidgetKind::Web => {
            let url = if source.contains("://") {
                source.to_string()
            } else {
                format!("https://{source}")
            };
            check_web_url(&url)?;
            Ok(url)
        }
        WidgetKind::Image if is_url => {
            check_web_url(source)?;
            Ok(source.to_string())
        }
        WidgetKind::Image if Path::new(source).is_file() => Ok(source.to_string()),
        WidgetKind::Image => Err(format!("파일을 찾을 수 없습니다: {source}")),
        WidgetKind::Slideshow if Path::new(source).is_dir() => Ok(source.to_string()),
        WidgetKind::Slideshow => Err(format!("폴더를 찾을 수 없습니다: {source}")),
        _ => Ok(source.to_string()),
    }
}

/// http/https만 받는다. file:이나 ms-msdt: 같은 다른 방식은 PC의 파일을 읽거나 프로그램을 실행할 수 있다.
fn check_web_url(url: &str) -> Result<(), String> {
    let parsed = Url::parse(url).map_err(|e| format!("잘못된 주소입니다: {e}"))?;
    if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
        Ok(())
    } else {
        Err("http 또는 https 주소만 쓸 수 있습니다.".into())
    }
}

/// 웹 위젯이 이 주소로 이동해도 되는지. 링크나 리디렉션도 저장할 때처럼 http/https만 받는다.
/// 예전에 로컬 파일로 저장해 둔 위젯은 그 파일만 열 수 있다.
fn may_navigate(url: &Url, saved: &str) -> bool {
    match url.scheme() {
        "http" | "https" => true,
        "about" => url.path() == "blank",
        "file" => Url::parse(saved)
            .ok()
            .filter(|saved| saved.scheme() == "file")
            .and_then(|saved| saved.to_file_path().ok())
            .is_some_and(|saved| url.to_file_path().is_ok_and(|path| path == saved)),
        _ => false,
    }
}

/// 위젯이 보여줄 로컬 사진·동영상만 asset 프로토콜로 읽을 수 있게 연다.
pub fn allow_widget_assets(app: &AppHandle, w: &Widget) {
    let scope = app.asset_protocol_scope();
    let result = match w.kind {
        WidgetKind::Image if !w.source.starts_with("http://") && !w.source.starts_with("https://") => {
            scope.allow_file(&w.source)
        }
        WidgetKind::Slideshow => scope.allow_directory(&w.source, false),
        _ => return,
    };
    if let Err(e) = result {
        eprintln!("위젯 '{}'의 파일 읽기를 허용하지 못했습니다: {e}", w.name);
    }
}

fn default_name(kind: WidgetKind, source: &str) -> String {
    let name = match kind {
        WidgetKind::Web => Url::parse(source).ok().and_then(|u| u.host_str().map(str::to_string)),
        WidgetKind::Image | WidgetKind::Slideshow => source
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        WidgetKind::Clock => Some("시계".into()),
        WidgetKind::Memo => Some("메모".into()),
        _ => kind.panel_name().map(str::to_string),
    };
    name.unwrap_or_else(|| "새 위젯".into())
}

/// 모니터 배치의 `[왼쪽, 위, 너비, 높이]`(물리 픽셀).
struct Screens {
    monitors: Vec<[i32; 4]>,
    /// 주 모니터의 작업 영역
    home: [i32; 4],
}

/// 작업 스레드에서는 메인 스레드에 물어보고 기다리므로, config를 잠그기 전에 불러야 교착이 생기지 않는다.
fn screens(app: &AppHandle) -> Option<Screens> {
    let monitors = app.available_monitors().ok()?;
    let primary = app.primary_monitor().ok()??;
    let area = primary.work_area();
    Some(Screens {
        monitors: monitors
            .iter()
            .map(|m| [m.position().x, m.position().y, m.size().width as i32, m.size().height as i32])
            .collect(),
        home: [area.position.x, area.position.y, area.size.width as i32, area.size.height as i32],
    })
}

/// 어느 모니터에도 걸쳐 있지 않은(모니터 분리 등) 위젯을 주 모니터로 옮기고, 옮긴 위젯을 돌려준다.
fn bring_on_screen(screens: &Screens, widgets: &mut [Widget]) -> Vec<Widget> {
    const MARGIN: i32 = 40;
    const START: i32 = 100;
    const STEP: i32 = 28;
    let mut moved = Vec::new();
    for w in widgets {
        let (width, height) = (w.width as i32, w.height as i32);
        let visible = screens.monitors.iter().any(|[x, y, mw, mh]| {
            w.x + width > x + MARGIN && w.x < x + mw - MARGIN && w.y + height > y + MARGIN && w.y < y + mh - MARGIN
        });
        if visible {
            continue;
        }
        // 같은 자리에 포개지지 않게 조금씩 비켜 놓고, 작업 영역을 넘으면 처음으로 돌아온다.
        let offset = START + STEP * moved.len() as i32;
        let [x, y, home_width, home_height] = screens.home;
        w.x = x + offset % (home_width - width).max(1);
        w.y = y + offset % (home_height - height).max(1);
        moved.push(w.clone());
    }
    moved
}

fn default_rect(app: &AppHandle, index: usize) -> (i32, i32, u32, u32) {
    let (origin, scale) = match app.primary_monitor() {
        Ok(Some(m)) => (*m.position(), m.scale_factor()),
        _ => (PhysicalPosition::new(0, 0), 1.0),
    };
    let offset = (index % 10) as i32 * (30.0 * scale) as i32;
    (
        origin.x + (200.0 * scale) as i32 + offset,
        origin.y + (150.0 * scale) as i32 + offset,
        (400.0 * scale) as u32,
        (300.0 * scale) as u32,
    )
}

fn apply_flags(win: &WebviewWindow, w: &Widget) {
    let top = w.layer == Layer::Top;
    let _ = win.set_ignore_cursor_events(w.click_through);
    let _ = win.set_always_on_top(top);
    if let Ok(hwnd) = win.hwnd() {
        desktop::set_pinned(hwnd.0 as isize, !top);
    }
    let _ = win.eval(page_script(w));
    apply_shape(win, w);
    apply_view(win, w);
}

/// 흐림 위젯의 창 영역을 이만큼(물리 픽셀) 덜 둥글게 잘라, 영역의 계단진 경계가
/// 페이지와 흐림 층이 그리는 매끄러운 모서리 바깥에 오게 한다.
const SMOOTH_EDGE: u32 = 4;

/// 모서리 둥글기 적용. 창 크기가 바뀔 때마다 다시 부른다.
fn apply_shape(win: &WebviewWindow, w: &Widget) {
    if let Ok(hwnd) = win.hwnd() {
        let radius = w.radius.min(w.width.min(w.height) / 2);
        let region = if has_backdrop(w.kind) { radius.saturating_sub(SMOOTH_EDGE) } else { radius };
        desktop::set_radius(hwnd.0 as isize, w.width, w.height, region);
    }
    apply_backdrop(win, w);
}

/// 창 뒤 바탕화면을 흐리게 비치는 위젯 종류. 웹·사진은 내용이 창을 덮으므로 제외한다.
fn has_backdrop(kind: WidgetKind) -> bool {
    matches!(kind, WidgetKind::Clock | WidgetKind::Memo) || kind.panel_name().is_some()
}

/// 흐림 층을 창 크기·둥글기·투명도에 맞추고, 실제로 깔렸을 때만 페이지에 data-backdrop="blur"를 단다.
fn apply_backdrop(win: &WebviewWindow, w: &Widget) {
    if !has_backdrop(w.kind) {
        return;
    }
    let Ok(hwnd) = win.hwnd() else {
        return;
    };
    let shape = backdrop::Shape { width: w.width, height: w.height, radius: w.radius, opacity: w.opacity };
    let (hwnd, page) = (hwnd.0 as isize, win.clone());
    let _ = win.run_on_main_thread(move || {
        let on = backdrop::set_widget(page.label(), hwnd, &shape);
        let _ = page.eval(backdrop::page_script(on));
    });
}

/// 설정창이 아크릴 바탕으로 만들어졌는지. 설정창을 새로 만들 때마다 정한다.
static SETTINGS_ACRYLIC: AtomicBool = AtomicBool::new(false);

fn apply_settings_backdrop(win: &WebviewWindow) {
    let on = SETTINGS_ACRYLIC.load(Ordering::SeqCst) && backdrop::effects_enabled();
    let _ = win.eval(backdrop::page_script(on));
}

/// Windows의 투명 효과 설정이 바뀌면 모든 창의 흐림을 다시 맞춘다.
pub fn refresh_backdrops(app: &AppHandle) {
    let widgets = app.state::<AppState>().config.lock().unwrap().widgets.clone();
    for w in &widgets {
        if let Some(win) = app.get_webview_window(&widget_label(&w.id)) {
            apply_backdrop(&win, w);
        }
    }
    if let Some(win) = app.get_webview_window("settings") {
        apply_settings_backdrop(&win);
    }
}

/// 웹 위젯의 확대 배율과 잘라 보기를 적용한다. 웹뷰를 창보다 크게 잡고 왼쪽 위로 밀어서,
/// 창에는 페이지의 원하는 부분만 보이게 한다.
/// 창 크기가 바뀌면 웹뷰 크기가 창에 맞게 되돌아가므로 그때마다 다시 부른다.
#[cfg(windows)]
fn apply_view(win: &WebviewWindow, w: &Widget) {
    use windows::Win32::Foundation::RECT;

    if w.kind != WidgetKind::Web {
        return;
    }
    let (Ok(size), Ok(scale)) = (win.inner_size(), win.scale_factor()) else {
        return;
    };
    let zoom = w.zoom;
    // 페이지 px → 화면 물리 픽셀
    let px = |v: f64| (v * zoom * scale).round() as i32;
    let (dx, dy) = (px(w.offset_x as f64), px(w.offset_y as f64));
    let width = (size.width as i32 + dx).max(px(w.page_width as f64));
    let bounds = RECT { left: -dx, top: -dy, right: width - dx, bottom: size.height as i32 };
    let _ = win.with_webview(move |webview| unsafe {
        let controller = webview.controller();
        let _ = controller.SetZoomFactor(zoom);
        let _ = controller.SetBounds(bounds);
    });
}

#[cfg(not(windows))]
fn apply_view(_win: &WebviewWindow, _w: &Widget) {}

const MOBILE_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";

/// WebView2 기본 사용자 에이전트. 모바일을 껐을 때 되돌리기 위해 첫 웹뷰에서 읽어둔다.
static DEFAULT_USER_AGENT: OnceLock<String> = OnceLock::new();

/// 웹 위젯의 사용자 에이전트(PC/모바일)를 정한 뒤 주소를 연다.
/// 웹 위젯은 빈 페이지로 만든 다음 이 함수로 열어서, 첫 로딩부터 맞는 화면을 받는다.
#[cfg(windows)]
fn load_web(win: &WebviewWindow, mobile: bool, url: String) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings2;
    use windows::core::{Interface, HSTRING, PWSTR};

    let _ = win.with_webview(move |webview| unsafe {
        let Ok(core) = webview.controller().CoreWebView2() else {
            return;
        };
        if let Ok(settings) = core.Settings().and_then(|s| s.cast::<ICoreWebView2Settings2>()) {
            if DEFAULT_USER_AGENT.get().is_none() {
                let mut current = PWSTR::null();
                if settings.UserAgent(&mut current).is_ok() {
                    let _ = DEFAULT_USER_AGENT.set(webview2_com::take_pwstr(current));
                }
            }
            let agent = if mobile {
                Some(MOBILE_USER_AGENT)
            } else {
                DEFAULT_USER_AGENT.get().map(String::as_str)
            };
            if let Some(agent) = agent {
                let _ = settings.SetUserAgent(&HSTRING::from(agent));
            }
        }
        let _ = core.Navigate(&HSTRING::from(url));
    });
}

#[cfg(not(windows))]
fn load_web(win: &WebviewWindow, _mobile: bool, url: String) {
    if let Ok(url) = Url::parse(&url) {
        let _ = win.navigate(url);
    }
}

/// 숨긴 웹 위젯의 페이지를 재우거나 다시 깨운다. 외부 페이지는 `playback-paused`를 받지 못한다.
/// WebView2는 보이지 않는 웹뷰만 재우므로 먼저 숨김으로 표시한다. 재우지 못해도 그대로 둔다.
#[cfg(windows)]
fn suspend_web(win: &WebviewWindow, on: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
    use webview2_com::TrySuspendCompletedHandler;
    use windows::core::Interface;

    let _ = win.with_webview(move |webview| unsafe {
        let controller = webview.controller();
        let Ok(core) = controller.CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_3>()) else {
            return;
        };
        if !on {
            let _ = core.Resume();
            let _ = controller.SetIsVisible(true);
        } else if controller.SetIsVisible(false).is_ok() {
            let _ = core.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))));
        }
    });
}

#[cfg(not(windows))]
fn suspend_web(_win: &WebviewWindow, _on: bool) {}

/// 페이지(안쪽 프레임 포함)가 `ms-msdt:` 같은 주소로 다른 프로그램을 실행하지 못하게 한다.
#[cfg(windows)]
fn block_external_apps(win: &WebviewWindow) {
    use webview2_com::LaunchingExternalUriSchemeEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_18;
    use windows::core::Interface;

    let _ = win.with_webview(move |webview| unsafe {
        let Ok(core) = webview.controller().CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_18>()) else {
            return;
        };
        let handler = LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| match args {
            Some(args) => args.SetCancel(true),
            None => Ok(()),
        }));
        let mut token = 0;
        let _ = core.add_LaunchingExternalUriScheme(&handler, &mut token);
    });
}

#[cfg(not(windows))]
fn block_external_apps(_win: &WebviewWindow) {}

fn open_widget(app: &AppHandle, w: &Widget) -> Result<(), String> {
    let url = match w.kind {
        WidgetKind::Web => WebviewUrl::External(Url::parse("about:blank").map_err(|e| e.to_string())?),
        _ => WebviewUrl::App(format!("widget.html?id={}", w.id).into()),
    };
    let id = w.id.clone();
    let mut builder = WebviewWindowBuilder::new(app, widget_label(&w.id), url);
    if has_backdrop(w.kind) && backdrop::effects_enabled() {
        builder = builder.initialization_script(backdrop::INIT_SCRIPT);
    }
    if w.kind == WidgetKind::Web {
        // 새 창을 여는 요청은 처리기를 달지 않으면 Tauri가 모두 막으므로 이동만 살핀다.
        let (app, id) = (app.clone(), w.id.clone());
        builder = builder.on_navigation(move |url| {
            let allowed = find(&app, &id).is_some_and(|w| may_navigate(url, &w.source));
            if !allowed {
                eprintln!("웹 위젯이 http·https가 아닌 주소로 가려는 것을 막았습니다: {}", url.scheme());
            }
            allowed
        });
    }
    let win = builder
        .title(&w.name)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .on_page_load(move |webview, payload| {
            if payload.event() == PageLoadEvent::Finished {
                if let Some(w) = find(webview.app_handle(), &id) {
                    let _ = webview.eval(page_script(&w));
                    apply_view(&webview, &w);
                    apply_backdrop(&webview, &w);
                }
            }
        })
        .build()
        .map_err(|e| e.to_string())?;
    if let Ok(hwnd) = win.hwnd() {
        let hwnd = hwnd.0 as isize;
        let _ = win.run_on_main_thread(move || desktop::hide_caption(hwnd));
    }
    if w.kind == WidgetKind::Web {
        crate::menu::attach_web_menu(&win, w.id.clone());
        block_external_apps(&win);
        load_web(&win, w.mobile, w.source.clone());
    }
    // 숨긴 채 기본 자리(주 모니터)에 만들어진 창을 저장된 자리로 한 번에 옮긴 뒤에 보인다.
    place_widget(&win, &w.id, PhysicalPosition::new(w.x, w.y), PhysicalSize::new(w.width, w.height));
    apply_flags(&win, w);
    if w.visible {
        if app.state::<AppState>().hidden_all.load(Ordering::SeqCst) {
            if w.kind == WidgetKind::Web {
                suspend_web(&win, true);
            }
        } else {
            show_widget(&win, w);
        }
    }
    Ok(())
}

fn show_widget(win: &WebviewWindow, w: &Widget) {
    if win.app_handle().state::<AppState>().hidden_all.load(Ordering::SeqCst) {
        return;
    }
    let _ = win.show();
    if w.layer == Layer::Desktop {
        if let Ok(hwnd) = win.hwnd() {
            desktop::push_bottom(hwnd.0 as isize);
        }
    }
}

/// 위젯 창을 없애고 완전히 사라질 때까지 기다린다. 그래야 곧바로 같은 라벨의 창을 다시 만들 수 있다.
/// 창은 메인 스레드가 없애므로 메인 스레드에서 부르면 안 된다.
fn close_widget(app: &AppHandle, win: &WebviewWindow, id: &str) {
    let (tx, rx) = mpsc::channel();
    win.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            let _ = tx.send(());
        }
    });
    if win.destroy().is_ok() {
        // 창이 이미 없으면 보내는 쪽이 버려져 바로 돌아온다.
        let _ = rx.recv();
    }
    app.state::<AppState>().placed.lock().unwrap().remove(id);
}

fn overlay_for(app: &AppHandle, id: &str) -> Option<WebviewWindow> {
    let suffix = format!("-{id}");
    app.webview_windows()
        .into_iter()
        .find(|(label, _)| label.starts_with(OVERLAY_PREFIX) && label.ends_with(&suffix))
        .map(|(_, win)| win)
}

fn open_overlay(app: &AppHandle, w: &Widget) -> Result<(), String> {
    let session = app.state::<AppState>().overlay_session.load(Ordering::SeqCst);
    let win = WebviewWindowBuilder::new(
        app,
        format!("{OVERLAY_PREFIX}{session}-{}", w.id),
        WebviewUrl::App(format!("overlay.html?id={}", w.id).into()),
    )
    .title("위젯 편집")
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .skip_taskbar(true)
    .always_on_top(true)
    .resizable(true)
    .min_inner_size(60.0, 40.0)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    // 위젯 창과 같은 자리에 한 번에 놓고, 끌 때 화면 가장자리와 다른 위젯에 붙게 한다.
    // 둘 다 창을 만든 메인 스레드에서 해야 한다.
    if let Ok(hwnd) = win.hwnd() {
        let (hwnd, handle, id) = (hwnd.0 as isize, app.clone(), w.id.clone());
        let (x, y, width, height) = (w.x, w.y, w.width as i32, w.height as i32);
        let _ = win.run_on_main_thread(move || {
            desktop::place(hwnd, x, y, width, height);
            desktop::enable_snap(hwnd, Box::new(move || other_rects(&handle, &id)));
        });
    }
    if !hidden_all(app) {
        let _ = win.show();
    }
    Ok(())
}

fn other_rects(app: &AppHandle, id: &str) -> Vec<[i32; 4]> {
    let state = app.state::<AppState>();
    let config = state.config.lock().unwrap();
    config
        .widgets
        .iter()
        .filter(|w| w.visible && w.id != id)
        .map(|w| [w.x, w.y, w.x + w.width as i32, w.y + w.height as i32])
        .collect()
}

pub fn apply_edit_mode(app: &AppHandle, on: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    change_edit_mode(app, on)
}

/// `window_lock`을 잡은 채로 부른다.
fn change_edit_mode(app: &AppHandle, on: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    if on {
        set_hidden_all(app, false);
    }
    let was = std::mem::replace(&mut *state.edit_mode.lock().unwrap(), on);
    if was == on {
        sync_tray_edit(app);
        return Ok(());
    }
    let result = if on {
        open_overlays(app).inspect_err(|_| {
            *state.edit_mode.lock().unwrap() = false;
            close_overlays(app);
        })
    } else {
        close_overlays(app);
        let ids: Vec<String> = state.media_ratio.lock().unwrap().keys().cloned().collect();
        for id in ids {
            snap_to_ratio(app, &id);
        }
        persist(app)
    };
    sync_tray_edit(app);
    let _ = app.emit("edit-mode-changed", is_edit_mode(app));
    notify_changed(app);
    result
}

/// 트레이 항목은 누르면 Windows가 스스로 체크를 뒤집으므로 실제 상태에 맞춘다.
fn sync_tray_edit(app: &AppHandle) {
    // set_checked는 메인 스레드를 기다리므로 잠금을 푼 뒤에 부른다.
    let item = app.state::<AppState>().tray_edit.lock().unwrap().clone();
    if let Some(item) = item {
        let _ = item.set_checked(is_edit_mode(app));
    }
}

fn open_overlays(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    state.overlay_session.fetch_add(1, Ordering::SeqCst);
    let widgets = state.config.lock().unwrap().widgets.clone();
    widgets.iter().filter(|w| w.visible).try_for_each(|w| open_overlay(app, w))
}

fn close_overlays(app: &AppHandle) {
    for (label, win) in app.webview_windows() {
        if label.starts_with(OVERLAY_PREFIX) {
            let _ = win.destroy();
        }
    }
}

pub fn restore_all(app: &AppHandle) {
    let screens = screens(app);
    let widgets = {
        let state = app.state::<AppState>();
        let mut config = state.config.lock().unwrap();
        if let Some(screens) = &screens {
            bring_on_screen(screens, &mut config.widgets);
        }
        config.widgets.clone()
    };
    for w in &widgets {
        allow_widget_assets(app, w);
    }
    for w in widgets.iter().filter(|w| w.visible) {
        if let Err(e) = open_widget(app, w) {
            eprintln!("위젯 '{}'을 열지 못했습니다: {e}", w.name);
        }
    }
}

/// 트레이의 '위젯을 화면 안으로 모으기': 보이지 않는 위치의 위젯을 주 모니터로 옮긴다.
pub fn gather(app: &AppHandle) -> Result<(), String> {
    let screens = screens(app).ok_or("모니터 정보를 읽지 못했습니다.")?;
    let moved = bring_on_screen(&screens, &mut app.state::<AppState>().config.lock().unwrap().widgets);
    for w in &moved {
        if let Some(win) = app.get_webview_window(&widget_label(&w.id)) {
            place_widget(&win, &w.id, PhysicalPosition::new(w.x, w.y), PhysicalSize::new(w.width, w.height));
        }
        place_overlay(app, w);
    }
    let saved = persist(app);
    notify_changed(app);
    saved
}

/// 편집 테두리가 열려 있으면 저장된 위젯 자리에 놓는다.
fn place_overlay(app: &AppHandle, w: &Widget) {
    if let Some(overlay) = overlay_for(app, &w.id) {
        let (page, x, y, width, height) = (overlay.clone(), w.x, w.y, w.width as i32, w.height as i32);
        let _ = overlay.run_on_main_thread(move || {
            if let Ok(hwnd) = page.hwnd() {
                desktop::place(hwnd.0 as isize, x, y, width, height);
            }
        });
    }
}

/// 탐색기가 다시 시작된 뒤 바탕화면 고정 위젯을 새 바탕화면 창에 다시 고정한다.
/// 고정된 창은 바탕화면 창이 소유하므로 함께 없어졌을 수 있다. 없어진 창은 저장된 자리에 새로 만든다.
pub fn repin_all(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    let widgets = state.config.lock().unwrap().widgets.clone();
    for w in widgets.iter().filter(|w| w.layer == Layer::Desktop) {
        match app.get_webview_window(&widget_label(&w.id)).and_then(|win| win.hwnd().ok()) {
            Some(hwnd) => desktop::set_pinned(hwnd.0 as isize, true),
            None if w.visible => {
                if let Err(e) = open_widget(app, w) {
                    eprintln!("위젯 '{}'을 다시 열지 못했습니다: {e}", w.name);
                }
            }
            None => {}
        }
    }
}

/// 메인 스레드가 아닌 곳에서 호출해야 한다.
pub fn open_settings(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }
    // 투명 효과가 꺼져 있으면 투명 창을 만들지 않는다. 바탕이 없으면 페이지 뒤로 바탕화면이 그대로 비친다.
    let glass = backdrop::effects_enabled();
    SETTINGS_ACRYLIC.store(false, Ordering::SeqCst);
    let mut builder = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("위젯 설정")
        .theme(Some(tauri::Theme::Dark))
        .inner_size(860.0, 680.0)
        .min_inner_size(600.0, 400.0)
        .center()
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Finished {
                apply_settings_backdrop(&webview);
            }
        });
    if glass {
        builder = builder.transparent(true).initialization_script(backdrop::INIT_SCRIPT);
    }
    let win = builder.build().map_err(|e| e.to_string())?;
    if glass {
        let acrylic = win.hwnd().is_ok_and(|hwnd| backdrop::set_acrylic(hwnd.0 as isize));
        SETTINGS_ACRYLIC.store(acrylic, Ordering::SeqCst);
        if !acrylic {
            let _ = win.set_background_color(Some(tauri::window::Color(32, 32, 32, 255)));
        }
        apply_settings_backdrop(&win);
    }
    Ok(())
}

/// 배율이 바뀌면 Windows가 위젯 창을 같은 논리 크기로 다시 잡는다. 그 위치·크기를 저장하고 모양을 맞춘다.
fn adopt_rescaled(app: &AppHandle, id: &str, win: &WebviewWindow) {
    let (Ok(pos), Ok(size)) = (win.outer_position(), win.inner_size()) else {
        return;
    };
    if size.width == 0 || size.height == 0 {
        return;
    }
    let mut changed = false;
    modify(app, id, |w| {
        changed = (w.width, w.height) != (size.width, size.height);
        if changed {
            w.x = pos.x;
            w.y = pos.y;
            w.width = size.width;
            w.height = size.height;
        }
    });
    if !changed {
        return;
    }
    if let Some(w) = find(app, id) {
        apply_shape(win, &w);
    }
    // 편집 모드에서는 끝낼 때 맞춘다.
    if !is_edit_mode(app) {
        snap_to_ratio(app, id);
    }
    if let Err(e) = persist(app) {
        eprintln!("바뀐 배율에 맞춘 위젯 크기를 저장하지 못했습니다: {e}");
    }
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let app = window.app_handle();
    let label = window.label();
    if let WindowEvent::CloseRequested { api, .. } = event {
        // Alt+F4로 창만 사라지면 '표시' 설정이나 편집 상태와 어긋난다.
        if label.starts_with(WIDGET_PREFIX) {
            api.prevent_close();
        } else if label.starts_with(OVERLAY_PREFIX) {
            api.prevent_close();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = apply_edit_mode(&app, false) {
                    eprintln!("편집 모드를 끝내지 못했습니다: {e}");
                }
            });
        }
        return;
    }
    if let Some(rest) = label.strip_prefix(OVERLAY_PREFIX) {
        // 오버레이를 옮기거나 크기를 바꾸면 위젯 창이 따라간다.
        // 이벤트 값 대신 현재 창 상태를 읽어서, 생성 직후의 늦은 이벤트가 위치를 덮어쓰지 않게 한다.
        if !matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_))
            || !window.is_visible().unwrap_or(false)
        {
            return;
        }
        let Some((_, id)) = rest.split_once('-') else {
            return;
        };
        // 마지막 저장 뒤에 옮긴 자리는 남지 않으므로 받지 않는다.
        if *app.state::<AppState>().closing.lock().unwrap() {
            return;
        }
        let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
            return;
        };
        if size.width == 0 || size.height == 0 {
            return;
        }
        modify(app, id, |w| {
            w.x = pos.x;
            w.y = pos.y;
            w.width = size.width;
            w.height = size.height;
        });
        if let Some(win) = app.get_webview_window(&widget_label(id)) {
            place_widget(&win, id, pos, size);
            if let Some(w) = find(app, id) {
                apply_shape(&win, &w);
            }
        }
    } else if let Some(id) = label.strip_prefix(WIDGET_PREFIX) {
        if let WindowEvent::Destroyed = event {
            backdrop::remove(label);
            app.state::<AppState>().placed.lock().unwrap().remove(id);
        }
        if let WindowEvent::Resized(_) = event {
            if let Some(win) = app.get_webview_window(label) {
                if rescaled(app, id, &win) {
                    // 편집 중에는 오버레이가 기준이다. 오버레이가 먼저 새 배율을 받아 위젯 창을 맞춰 둔 뒤에
                    // 위젯 창이 배율을 받으면 한 번 더 커지거나 작아지므로, 오버레이 자리로 되돌린다.
                    match overlay_for(app, id).filter(|overlay| overlay.is_visible().unwrap_or(false)) {
                        Some(overlay) => {
                            if let (Ok(pos), Ok(size)) = (overlay.outer_position(), overlay.inner_size()) {
                                place_widget(&win, id, pos, size);
                            }
                        }
                        None => adopt_rescaled(app, id, &win),
                    }
                }
                // 창 크기가 바뀌면 웹뷰가 창 크기로 되돌아가므로 잘라 보기를 다시 적용한다.
                if let Some(w) = find(app, id) {
                    apply_view(&win, &w);
                }
            }
        }
        // 바탕화면 고정 위젯은 클릭해서 활성화돼도 다시 맨 아래로 내린다.
        if let WindowEvent::Focused(true) = event {
            if find(app, id).is_some_and(|w| w.layer == Layer::Desktop) {
                if let Ok(hwnd) = window.hwnd() {
                    desktop::push_bottom(hwnd.0 as isize);
                }
            }
        }
    }
}

// 창을 만드는 명령은 async여야 한다. 동기 명령은 메인 스레드에서 돌기 때문에
// 그 안에서 창을 만들면 Windows에서 교착(앱 멈춤)이 생긴다.
#[tauri::command]
pub fn get_widgets(app: AppHandle) -> Vec<Widget> {
    app.state::<AppState>().config.lock().unwrap().widgets.clone()
}

#[tauri::command]
pub fn get_widget(app: AppHandle, id: String) -> Option<Widget> {
    let state = app.state::<AppState>();
    sync_timers(&state, &mut state.config.lock().unwrap());
    find(&app, &id)
}

#[tauri::command]
pub async fn add_widget(app: AppHandle, kind: WidgetKind, source: String) -> Result<Widget, String> {
    let source = normalize_source(kind, &source)?;
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    set_hidden_all(&app, false);
    let count = state.config.lock().unwrap().widgets.len();
    let (x, y, width, height) = default_rect(&app, count);
    let widget = Widget {
        id: new_id(),
        name: default_name(kind, &source),
        kind,
        source,
        x,
        y,
        width,
        height,
        opacity: 1.0,
        layer: Layer::Desktop,
        locked: false,
        click_through: false,
        visible: true,
        mobile: false,
        zoom: 1.0,
        page_width: 0,
        offset_x: 0,
        offset_y: 0,
        refresh_minutes: 0,
        radius: 0,
        slide_seconds: 10,
        options: serde_json::Value::Null,
        data: serde_json::Value::Null,
    };
    allow_widget_assets(&app, &widget);
    state.config.lock().unwrap().widgets.push(widget.clone());
    if let Err(e) = open_widget(&app, &widget) {
        state.config.lock().unwrap().widgets.retain(|w| w.id != widget.id);
        return Err(e);
    }
    persist(&app)?;
    // 새 위젯은 바로 옮기고 크기를 맞출 수 있게 편집 모드로 들어간다.
    if is_edit_mode(&app) {
        open_overlay(&app, &widget)?;
    } else {
        change_edit_mode(&app, true)?;
    }
    Ok(widget)
}

/// 설정창과 우클릭 메뉴가 바꿀 수 있는 값. 있는 것만 반영하고 나머지는 앱 쪽 값을 그대로 둔다.
/// 종류, 위치·크기, 위젯 화면이 주인인 `data`는 바꿀 수 없다.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct WidgetPatch {
    pub name: Option<String>,
    pub source: Option<String>,
    pub opacity: Option<f64>,
    pub layer: Option<Layer>,
    pub locked: Option<bool>,
    pub click_through: Option<bool>,
    pub visible: Option<bool>,
    pub mobile: Option<bool>,
    pub zoom: Option<f64>,
    pub page_width: Option<u32>,
    pub offset_x: Option<i32>,
    pub offset_y: Option<i32>,
    pub refresh_minutes: Option<u32>,
    pub radius: Option<u32>,
    pub slide_seconds: Option<u32>,
    pub options: Option<serde_json::Value>,
}

impl WidgetPatch {
    fn apply(self, w: &mut Widget) {
        fn put<T>(field: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *field = value;
            }
        }
        put(&mut w.name, self.name);
        // 메모 내용은 위젯에서만 고친다.
        if w.kind != WidgetKind::Memo {
            put(&mut w.source, self.source);
        }
        put(&mut w.opacity, self.opacity.map(|v| v.clamp(0.1, 1.0)));
        put(&mut w.layer, self.layer);
        put(&mut w.locked, self.locked);
        put(&mut w.click_through, self.click_through);
        put(&mut w.visible, self.visible);
        put(&mut w.mobile, self.mobile);
        put(&mut w.zoom, self.zoom.map(|v| if v.is_finite() { v.clamp(0.25, 3.0) } else { 1.0 }));
        put(&mut w.page_width, self.page_width);
        put(&mut w.offset_x, self.offset_x.map(|v| v.max(0)));
        put(&mut w.offset_y, self.offset_y.map(|v| v.max(0)));
        put(&mut w.refresh_minutes, self.refresh_minutes);
        put(&mut w.radius, self.radius);
        put(&mut w.slide_seconds, self.slide_seconds.map(|v| v.max(1)));
        put(&mut w.options, self.options);
    }
}

/// 한 번 잠근 채로 바뀐 값만 고치고, 고치기 전과 후를 돌려준다.
fn patch_widget(config: &Mutex<Config>, id: &str, patch: WidgetPatch) -> Option<(Widget, Widget)> {
    let mut config = config.lock().unwrap();
    let w = config.widgets.iter_mut().find(|w| w.id == id)?;
    let old = w.clone();
    patch.apply(w);
    Some((old, w.clone()))
}

#[tauri::command]
pub async fn update_widget(app: AppHandle, id: String, patch: WidgetPatch) -> Result<(), String> {
    apply_update(&app, &id, patch)
}

/// 설정창·우클릭 메뉴에서 바꾼 값 반영.
/// 창을 만들 수 있으므로 메인 스레드가 아닌 곳에서 호출해야 한다.
pub fn apply_update(app: &AppHandle, id: &str, mut patch: WidgetPatch) -> Result<(), String> {
    const NOT_FOUND: &str = "위젯을 찾을 수 없습니다.";
    let app = app.clone();
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    if let Some(source) = patch.source.take() {
        // 파일을 확인하느라 오래 걸릴 수 있어 config를 잠그기 전에 한다. 종류는 바뀌지 않는다.
        let kind = find(&app, id).ok_or(NOT_FOUND)?.kind;
        patch.source = Some(normalize_source(kind, &source)?);
    }
    let (old, new) = patch_widget(&state.config, id, patch).ok_or(NOT_FOUND)?;
    allow_widget_assets(&app, &new);

    match app.get_webview_window(&widget_label(&new.id)) {
        // 숨기기만 하면 페이지가 계속 돌아 메모리와 타이머가 남는다. 다시 켜면 새로 만든다.
        Some(win) if !new.visible => close_widget(&app, &win, &new.id),
        Some(win) => {
            if new.kind == WidgetKind::Web && (new.source != old.source || new.mobile != old.mobile) {
                load_web(&win, new.mobile, new.source.clone());
            }
            let _ = win.set_title(&new.name);
            apply_flags(&win, &new);
            show_widget(&win, &new);
        }
        None if new.visible => open_widget(&app, &new)?,
        None => {}
    }

    if is_edit_mode(&app) {
        match overlay_for(&app, &new.id) {
            Some(overlay) if new.visible && !hidden_all(&app) => {
                let _ = overlay.show();
            }
            Some(overlay) => {
                let _ = overlay.hide();
            }
            None if new.visible => open_overlay(&app, &new)?,
            None => {}
        }
    }

    persist(&app)?;
    let _ = app.emit("widget-updated", &new.id);
    Ok(())
}

#[tauri::command]
pub async fn remove_widget(app: AppHandle, id: String) -> Result<(), String> {
    delete(&app, &id)
}

/// 메인 스레드가 아닌 곳에서 호출해야 한다.
pub fn delete(app: &AppHandle, id: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    if let Some(win) = app.get_webview_window(&widget_label(id)) {
        let _ = win.destroy();
    }
    if let Some(overlay) = overlay_for(app, id) {
        let _ = overlay.destroy();
    }
    state.media_ratio.lock().unwrap().remove(id);
    state.config.lock().unwrap().widgets.retain(|w| w.id != id);
    state.writes.lock().unwrap().remove(id);
    persist(app)?;
    notify_changed(app);
    Ok(())
}

/// 위젯 페이지가 동영상 비율을 알려준다(사진이면 None). 편집 중이 아니면 바로 창을 맞춘다.
#[tauri::command]
pub async fn set_media_ratio(app: AppHandle, id: String, ratio: Option<f64>) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        let mut ratios = state.media_ratio.lock().unwrap();
        match ratio.filter(|r| r.is_finite() && *r > 0.0) {
            Some(r) => ratios.insert(id.clone(), r),
            None => ratios.remove(&id),
        };
    }
    // 바뀐 것이 없으면 쓰지 않는다. 위젯이 열리기만 해도 저장되면 백업이 까닭 없이 밀려난다.
    if !is_edit_mode(&app) && snap_to_ratio(&app, &id) {
        persist(&app)?;
    }
    Ok(())
}

#[tauri::command]
pub fn get_edit_mode(app: AppHandle) -> bool {
    is_edit_mode(&app)
}

#[tauri::command]
pub async fn set_edit_mode(app: AppHandle, on: bool) -> Result<(), String> {
    apply_edit_mode(&app, on)
}

/// 전체화면 앱이 떠 있거나 모든 위젯을 숨긴 상태인지. 새로 열린 위젯 페이지가 처음 상태를 맞출 때 묻는다.
#[tauri::command]
pub fn get_playback_paused(app: AppHandle) -> bool {
    effective_paused(&app)
}

async fn persist_off_thread(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || persist(&app)).await.map_err(|e| e.to_string())?
}

/// 위젯 페이지가 저장을 보낸 순서: (페이지 번호, 그 페이지의 몇 번째 저장인지).
type WriteOrder = (u32, u32);

/// 명령은 보낸 순서대로 처리된다는 보장이 없으므로, 더 새 내용이 먼저 닿았으면 그대로 둔다.
fn store_in_order<T>(
    config: &mut Config,
    writes: &mut HashMap<String, WriteOrder>,
    id: &str,
    order: WriteOrder,
    store: impl FnOnce(&mut Widget) -> T,
) -> Option<T> {
    let w = config.widgets.iter_mut().find(|w| w.id == id)?;
    if writes.get(id).is_some_and(|last| *last >= order) {
        return None;
    }
    writes.insert(id.to_string(), order);
    Some(store(w))
}

/// 메모 위젯이 입력 내용을 저장한다.
#[tauri::command]
pub async fn set_memo_text(app: AppHandle, id: String, text: String, page: u32, write: u32) -> Result<(), String> {
    let state = app.state::<AppState>();
    {
        let mut config = state.config.lock().unwrap();
        let mut writes = state.writes.lock().unwrap();
        store_in_order(&mut config, &mut writes, &id, (page, write), |w| {
            if w.kind == WidgetKind::Memo {
                w.source = text;
            }
        });
    }
    persist_off_thread(app.clone()).await
}

/// 패널 위젯이 자기 내용(할 일 목록 등)을 저장한다.
#[tauri::command]
pub async fn set_widget_data(
    app: AppHandle,
    id: String,
    data: serde_json::Value,
    page: u32,
    write: u32,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let ring = {
        let mut config = state.config.lock().unwrap();
        sync_timers(&state, &mut config);
        let mut writes = state.writes.lock().unwrap();
        store_in_order(&mut config, &mut writes, &id, (page, write), |w| timer::store(w, data, timer::now()))
    };
    if ring == Some(true) {
        timer::ring();
    }
    // 다음 알람까지 남은 시간이 달라졌을 수 있다.
    if let Some(watcher) = state.watcher.get() {
        watcher.unpark();
    }
    persist_off_thread(app.clone()).await
}

/// 끝난 타이머를 다음 단계로 넘기며 알람을 울리고, 다음 알람까지 남은 시간을 돌려준다.
/// 위젯이 숨겨져 페이지가 없어도 울리도록 모든 타이머의 알람을 여기서 맡는다.
pub fn ring_timers(app: &AppHandle) -> Option<Duration> {
    /// 두 시계의 눈금 차이는 이보다 훨씬 작다. 이만큼 어긋나면 시계가 고쳐진 것이다.
    const CORRECTION_MS: i64 = 1000;
    let state = app.state::<AppState>();
    let (mut changed, mut sound, mut next) = (false, false, None);
    {
        let mut config = state.config.lock().unwrap();
        let corrected = sync_timers(&state, &mut config).abs() >= CORRECTION_MS;
        let now = timer::now();
        for w in &mut config.widgets {
            if let Some(loud) = timer::advance(w, now) {
                changed = true;
                sound |= loud;
            }
            if let Some(end) = timer::end_at(w) {
                // 앱이 갑자기 꺼져도 고쳐진 시계에 맞는 종료 시각이 남아 있게 한다.
                changed |= corrected;
                let left = (end - now).max(0) as u64;
                next = Some(next.map_or(left, |soonest: u64| soonest.min(left)));
            }
        }
    }
    if sound {
        timer::ring();
    }
    if changed {
        if let Err(e) = persist(app) {
            eprintln!("타이머를 저장하지 못했습니다: {e}");
        }
    }
    next.map(Duration::from_millis)
}

/// 위젯 페이지가 열릴 때마다 더 큰 번호를 받는다. 앱이 끝나는 중이면 새로 열린 페이지도 잠근다.
#[tauri::command]
pub fn open_page(app: AppHandle, window: WebviewWindow) -> u32 {
    static PAGE: AtomicU32 = AtomicU32::new(1);
    // 잠그고 푸는 순서가 바뀌지 않게, 페이지에 보낼 때까지 closing을 잡고 있는다.
    let state = app.state::<AppState>();
    let closing = state.closing.lock().unwrap();
    if *closing {
        let _ = window.eval("document.body.inert=true");
    }
    PAGE.fetch_add(1, Ordering::SeqCst)
}

/// 위젯 페이지가 남은 내용을 모두 저장했는지 알린다.
#[tauri::command]
pub fn edits_flushed(app: AppHandle, window: WebviewWindow, token: u32, saved: bool) {
    if let Some(done) = app.state::<AppState>().flushes.lock().unwrap().get(&token) {
        let _ = done.send((window.label().to_string(), saved));
    }
}

/// 열려 있는 위젯을 잠그고 남은 내용을 저장하게 한 뒤, 모두 답할 때까지 기다린다.
/// 저장하지 못했거나 답하지 않는 위젯이 있으면 오류다.
/// 페이지와 명령이 메인 스레드를 거치므로 메인 스레드에서 부르면 안 된다.
fn flush_edits(app: &AppHandle) -> Result<(), String> {
    /// Windows가 창을 '응답 없음'으로 보는 시간(HungAppTimeout 기본값)과 같다. 이만큼 답이 없는 페이지는 멈춘 것으로 본다.
    const HUNG_AFTER: Duration = Duration::from_secs(5);
    static TOKEN: AtomicU32 = AtomicU32::new(0);

    let state = app.state::<AppState>();
    let token = TOKEN.fetch_add(1, Ordering::SeqCst);
    let (done, answers) = mpsc::channel();
    state.flushes.lock().unwrap().insert(token, done.clone());
    let widgets = state.config.lock().unwrap().widgets.clone();
    let mut waiting = HashSet::new();
    for w in widgets.iter().filter(|w| w.kind != WidgetKind::Web) {
        let label = widget_label(&w.id);
        let Some(win) = app.get_webview_window(&label) else {
            continue;
        };
        waiting.insert(label.clone());
        let (answer, page) = (done.clone(), label.clone());
        let script = format!("window.__deskwidgetFlush?(window.__deskwidgetFlush({token}),'asked'):'unopened'");
        let asked = win.eval_with_callback(script, move |result| match result.as_str() {
            "\"asked\"" => {}
            // 아직 다 열리지 않은 페이지에는 고친 내용이 없다.
            "\"unopened\"" => drop(answer.send((page.clone(), true))),
            _ => drop(answer.send((page.clone(), false))),
        });
        if asked.is_err() {
            let _ = done.send((label, false));
        }
    }
    let unsaved = wait_for_answers(&answers, waiting, HUNG_AFTER);
    state.flushes.lock().unwrap().remove(&token);
    if unsaved.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> =
        widgets.iter().filter(|w| unsaved.contains(&widget_label(&w.id))).map(|w| w.name.as_str()).collect();
    Err(format!("저장하지 못했거나 응답하지 않는 위젯: {}", names.join(", ")))
}

/// 모두 답하거나, 전부 합쳐 `limit`이 지날 때까지 기다린다. 저장하지 못했다고 답했거나 답하지 않은 쪽을 돌려준다.
fn wait_for_answers(
    answers: &mpsc::Receiver<(String, bool)>,
    mut waiting: HashSet<String>,
    limit: Duration,
) -> HashSet<String> {
    let deadline = Instant::now() + limit;
    let mut unsaved = HashSet::new();
    while !waiting.is_empty() {
        let Ok((label, saved)) = answers.recv_timeout(deadline.saturating_duration_since(Instant::now())) else {
            break;
        };
        if waiting.remove(&label) && !saved {
            unsaved.insert(label);
        }
    }
    unsaved.extend(waiting);
    unsaved
}

/// 앱을 끝내거나 업데이트를 설치하는 동안. 위젯은 마지막 저장 뒤에 더 고칠 수 없게 잠기고, 끝내지 않아 이 값이 버려지면 풀린다.
pub struct Closing(AppHandle);

impl Closing {
    /// 이미 끝내는 중이면 None.
    pub fn begin(app: &AppHandle) -> Option<Self> {
        let already = std::mem::replace(&mut *app.state::<AppState>().closing.lock().unwrap(), true);
        (!already).then(|| Self(app.clone()))
    }

    /// 위젯에 입력 중이던 내용까지 디스크에 저장한다. 하나라도 저장하지 못했으면 오류다.
    pub async fn save(&self) -> Result<(), String> {
        let app = self.0.clone();
        tauri::async_runtime::spawn_blocking(move || {
            // 일부 위젯이 실패해도 나머지는 저장한다.
            let flushed = flush_edits(&app);
            persist(&app)?;
            flushed
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        let app = &self.0;
        let state = app.state::<AppState>();
        let widgets = state.config.lock().unwrap().widgets.clone();
        let mut closing = state.closing.lock().unwrap();
        *closing = false;
        for w in widgets.iter().filter(|w| w.kind != WidgetKind::Web) {
            if let Some(win) = app.get_webview_window(&widget_label(&w.id)) {
                let _ = win.eval("document.body.inert=false");
            }
        }
        drop(closing);
        // 잠긴 동안 끌어도 반영하지 않았으므로, 편집 테두리를 위젯 자리로 되돌린다.
        for w in &widgets {
            place_overlay(app, w);
        }
    }
}

/// 설정을 온전히 읽지 못했을 때 설정창에 보일 내용.
#[tauri::command]
pub fn get_recovery(app: AppHandle) -> Option<Recovery> {
    app.state::<AppState>().recovery.lock().unwrap().clone()
}

/// 주인이 알림을 봤다. 원본을 아직 따로 남기지 못했으면 저장이 막혀 있으므로 지우지 않는다.
#[tauri::command]
pub fn dismiss_recovery(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut recovery = state.recovery.lock().unwrap();
    if recovery.as_ref().is_some_and(|r| !r.unpreserved) {
        config::clear_notice(&app)?;
        *recovery = None;
    }
    Ok(())
}

/// 슬라이드쇼 위젯: 폴더 안의 사진 파일 경로를 이름순으로 돌려준다.
#[tauri::command]
pub async fn list_slides(app: AppHandle, id: String) -> Vec<String> {
    tauri::async_runtime::spawn_blocking(move || read_slides(&app, &id)).await.unwrap_or_default()
}

fn read_slides(app: &AppHandle, id: &str) -> Vec<String> {
    const EXTENSIONS: [&str; 6] = ["gif", "webp", "png", "apng", "jpg", "jpeg"];
    let Some(w) = find(app, id) else {
        return Vec::new();
    };
    // 시작할 때 연결되지 않았던 네트워크 드라이브는 이제야 실제 경로가 확인된다.
    allow_widget_assets(app, &w);
    let mut files: Vec<String> = std::fs::read_dir(&w.source)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        })
        .filter_map(|path| path.to_str().map(str::to_string))
        .collect();
    files.sort();
    files
}

/// 단축키·트레이: 모든 위젯을 잠시 숨기거나 다시 보인다. 위젯별 '표시' 설정은 건드리지 않는다.
/// 메인 스레드가 아닌 곳에서 호출해야 한다.
pub fn toggle_hidden_all(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    set_hidden_all(app, !hidden_all(app));
}

/// `window_lock`을 잡은 채로 부른다.
fn set_hidden_all(app: &AppHandle, hidden: bool) {
    let state = app.state::<AppState>();
    if state.hidden_all.swap(hidden, Ordering::SeqCst) == hidden {
        return;
    }
    announce_paused(app);
    let editing = is_edit_mode(app);
    let widgets = state.config.lock().unwrap().widgets.clone();
    for w in widgets.iter().filter(|w| w.visible) {
        if let Some(win) = app.get_webview_window(&widget_label(&w.id)) {
            if hidden {
                let _ = win.hide();
            }
            // 전체화면 앱이 떠 있기만 할 때는 재우지 않는다. 재우려면 숨겨야 해서 다른 모니터의 위젯이 빈다.
            if w.kind == WidgetKind::Web {
                suspend_web(&win, hidden);
            }
            if !hidden {
                show_widget(&win, w);
            }
        }
        if let Some(overlay) = overlay_for(app, &w.id).filter(|_| editing) {
            let _ = if hidden { overlay.hide() } else { overlay.show() };
        }
    }
}

/// 단축키·트레이: 클릭 통과가 켜진 위젯이 있으면 모두 끄고, 없으면 모두 켠다.
pub fn toggle_click_through_all(app: &AppHandle) {
    let widgets = {
        let state = app.state::<AppState>();
        let mut config = state.config.lock().unwrap();
        let on = !config.widgets.iter().any(|w| w.click_through);
        for w in config.widgets.iter_mut() {
            w.click_through = on;
        }
        config.widgets.clone()
    };
    for w in &widgets {
        if let Some(win) = app.get_webview_window(&widget_label(&w.id)) {
            let _ = win.set_ignore_cursor_events(w.click_through);
        }
    }
    if let Err(e) = persist(app) {
        eprintln!("클릭 통과 설정을 저장하지 못했습니다: {e}");
    }
    notify_changed(app);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn widget(id: &str, kind: &str, source: &str, data: Value) -> Widget {
        serde_json::from_value(json!({
            "id": id, "name": id, "kind": kind, "source": source,
            "x": 10, "y": 20, "width": 300, "height": 200, "opacity": 1.0,
            "layer": "desktop", "locked": false, "clickThrough": false, "visible": true,
            "radius": 24, "options": { "hideDone": false }, "data": data
        }))
        .unwrap()
    }

    fn config(widgets: Vec<Widget>) -> Mutex<Config> {
        Mutex::new(Config { widgets, autostart_initialized: true })
    }

    fn patch(value: Value) -> WidgetPatch {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_settings_change_touches_only_the_changed_fields() {
        let config = config(vec![
            widget("memo", "memo", "새 메모", Value::Null),
            widget("todo", "todo", "", json!({ "items": [{ "text": "우유", "done": true }] })),
        ]);
        // 설정창이 옛 내용이나 바꿀 수 없는 값을 함께 보내도 반영하지 않는다.
        let stale = json!({ "opacity": 0.5, "source": "옛 메모", "data": null, "x": 999, "kind": "web" });
        let (old, new) = patch_widget(&config, "memo", patch(stale)).unwrap();
        assert_eq!((old.opacity, new.opacity), (1.0, 0.5));
        patch_widget(&config, "todo", patch(json!({ "options": { "hideDone": true }, "data": null }))).unwrap();

        let widgets = &config.lock().unwrap().widgets;
        let (memo, todo) = (&widgets[0], &widgets[1]);
        assert_eq!((memo.source.as_str(), memo.kind, memo.x, memo.radius), ("새 메모", WidgetKind::Memo, 10, 24));
        assert_eq!(todo.data["items"][0]["text"], "우유");
        assert_eq!(todo.options["hideDone"], true);
        assert_eq!(todo.opacity, 1.0);
    }

    #[test]
    fn edits_arriving_during_settings_changes_are_never_lost() {
        let config = config(vec![widget("a", "memo", "", json!(0))]);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for n in 0..2000 {
                    patch_widget(&config, "a", patch(json!({ "radius": n }))).unwrap();
                }
            });
            for n in 0..2000 {
                {
                    let w = &mut config.lock().unwrap().widgets[0];
                    w.source = n.to_string();
                    w.data = json!(n);
                }
                std::thread::yield_now();
                let w = &config.lock().unwrap().widgets[0];
                assert_eq!((w.source.as_str(), &w.data), (n.to_string().as_str(), &json!(n)));
            }
        });
        assert_eq!(config.lock().unwrap().widgets[0].radius, 1999);
    }

    #[test]
    fn patched_values_stay_in_range_and_unknown_widgets_are_reported() {
        let config = config(vec![widget("a", "web", "https://example.com", Value::Null)]);
        let extreme = json!({ "opacity": 0, "zoom": 9, "offsetX": -5, "slideSeconds": 0 });
        let (_, w) = patch_widget(&config, "a", patch(extreme)).unwrap();
        assert_eq!((w.opacity, w.zoom, w.offset_x, w.slide_seconds), (0.1, 3.0, 0, 1));
        assert!(patch_widget(&config, "gone", WidgetPatch::default()).is_none());
    }

    #[test]
    fn web_widgets_only_go_to_http_https_or_their_own_saved_file() {
        let go = |url: &str, saved: &str| may_navigate(&Url::parse(url).unwrap(), saved);
        for url in ["https://example.com/a", "http://192.168.0.2:8080", "about:blank"] {
            assert!(go(url, "https://example.com"), "{url}");
        }
        for url in ["file:///C:/a.html", "ms-msdt:/id", "javascript:alert(1)", "data:text/html,x", "ftp://example.com/", "edge://settings"] {
            assert!(!go(url, "https://example.com"), "{url}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_saved_local_file_still_opens_but_no_other_file_does() {
        let go = |url: &str, saved: &str| may_navigate(&Url::parse(url).unwrap(), saved);
        let saved = "file:///c:/내 문서/시간표 [1].html";
        assert!(go("file:///C:/%EB%82%B4%20%EB%AC%B8%EC%84%9C/%EC%8B%9C%EA%B0%84%ED%91%9C%20[1].html#top", saved));
        assert!(go("file:///C:/a.html", "file://C:/a.html"));
        assert!(go("file://nas/share/a.html", "file://nas/share/a.html"));
        assert!(!go("file:///C:/Windows/win.ini", saved));
        assert!(go("https://example.com", saved));
    }

    #[test]
    fn a_hung_widget_does_not_hold_up_the_exit() {
        let labels = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<HashSet<_>>();
        let (done, answers) = mpsc::channel();
        done.send(("widget-a".to_string(), true)).unwrap();
        let unsaved = wait_for_answers(&answers, labels(&["widget-a", "widget-b"]), Duration::from_millis(50));
        assert_eq!(unsaved, labels(&["widget-b"]));

        done.send(("widget-b".to_string(), true)).unwrap();
        assert!(wait_for_answers(&answers, labels(&["widget-b"]), Duration::from_secs(60)).is_empty());
    }

    #[test]
    fn a_failed_save_is_not_taken_for_success() {
        let (done, answers) = mpsc::channel();
        done.send(("widget-a".to_string(), false)).unwrap();
        done.send(("widget-b".to_string(), true)).unwrap();
        let waiting = HashSet::from(["widget-a".to_string(), "widget-b".to_string()]);
        let unsaved = wait_for_answers(&answers, waiting, Duration::from_secs(60));
        assert_eq!(unsaved, HashSet::from(["widget-a".to_string()]));
    }

    #[test]
    fn an_older_write_never_lands_on_a_newer_one() {
        let mut config = config(vec![widget("a", "memo", "", Value::Null)]).into_inner().unwrap();
        let mut writes = HashMap::new();
        let mut write = |order, text: &str| {
            store_in_order(&mut config, &mut writes, "a", order, |w| w.source = text.to_string());
            config.widgets[0].source.clone()
        };
        assert_eq!(write((1, 2), "새 글"), "새 글");
        assert_eq!(write((1, 1), "옛 글"), "새 글");
        // 새로 고친 페이지는 저장 번호를 처음부터 센다.
        assert_eq!(write((2, 1), "새 페이지"), "새 페이지");
        assert_eq!(write((1, 3), "앞 페이지"), "새 페이지");
        assert!(store_in_order(&mut config, &mut writes, "gone", (9, 9), |_| ()).is_none());
    }
}
