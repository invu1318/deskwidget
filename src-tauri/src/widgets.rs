use crate::backdrop;
use crate::config::{self, Config, Layer, Loaded, Widget, WidgetKind};
use crate::desktop;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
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
    /// 읽지 못한 설정 파일을 아직 따로 남기지 못했다. 남기기 전에는 저장하지 않는다.
    unpreserved: AtomicBool,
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
            unpreserved: AtomicBool::new(loaded.unpreserved),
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

/// 위젯 창을 편집된 영역 안에 들어가는 영상 비율 크기로 줄인다(왼쪽 위 고정).
/// 동영상은 비율이 안 맞는 여백을 검게 칠하므로 여백 자체를 없앤다.
fn snap_to_ratio(app: &AppHandle, id: &str) {
    let Some(ratio) = app.state::<AppState>().media_ratio.lock().unwrap().get(id).copied() else {
        return;
    };
    let mut size = None;
    modify(app, id, |w| {
        let (width, height) = (w.width as f64, w.height as f64);
        if width / height > ratio {
            w.width = (height * ratio).round().max(1.0) as u32;
        } else {
            w.height = (width / ratio).round().max(1.0) as u32;
        }
        size = Some((PhysicalPosition::new(w.x, w.y), PhysicalSize::new(w.width, w.height)));
    });
    if let (Some((pos, size)), Some(win)) = (size, app.get_webview_window(&widget_label(id))) {
        place_widget(&win, id, pos, size);
        if let Some(w) = find(app, id) {
            apply_shape(&win, &w);
        }
    }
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

pub fn persist(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    // 저장 순서를 잡은 뒤에 값을 읽어야 옛 값이 새 값을 덮어쓰지 않는다.
    let _saving = state.save_lock.lock().unwrap();
    if state.unpreserved.load(Ordering::SeqCst) {
        config::preserve_original(app)?;
        state.unpreserved.store(false, Ordering::SeqCst);
    }
    let config = state.config.lock().unwrap().clone();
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
        if let Some(overlay) = overlay_for(app, &w.id) {
            let (page, x, y, width, height) = (overlay.clone(), w.x, w.y, w.width as i32, w.height as i32);
            let _ = overlay.run_on_main_thread(move || {
                if let Ok(hwnd) = page.hwnd() {
                    desktop::place(hwnd.0 as isize, x, y, width, height);
                }
            });
        }
    }
    let saved = persist(app);
    notify_changed(app);
    saved
}

/// 탐색기가 다시 시작된 뒤 바탕화면 고정 위젯을 새 바탕화면 창에 다시 고정한다.
pub fn repin_all(app: &AppHandle) {
    let widgets = app.state::<AppState>().config.lock().unwrap().widgets.clone();
    for w in widgets.iter().filter(|w| w.layer == Layer::Desktop) {
        if let Some(hwnd) = app.get_webview_window(&widget_label(&w.id)).and_then(|win| win.hwnd().ok()) {
            desktop::set_pinned(hwnd.0 as isize, true);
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

#[tauri::command]
pub async fn update_widget(app: AppHandle, widget: Widget) -> Result<(), String> {
    apply_update(&app, widget)
}

/// 설정창·우클릭 메뉴에서 바꾼 값 반영. 종류와 위치·크기는 앱 쪽 값을 유지한다.
/// 창을 만들 수 있으므로 메인 스레드가 아닌 곳에서 호출해야 한다.
pub fn apply_update(app: &AppHandle, widget: Widget) -> Result<(), String> {
    let app = app.clone();
    let state = app.state::<AppState>();
    let _windows = state.window_lock.lock().unwrap();
    let old = find(&app, &widget.id).ok_or("위젯을 찾을 수 없습니다.")?;
    // 메모 내용은 위젯에서만 고치므로, 설정창이 가진 옛 내용으로 덮어쓰지 않는다.
    let source = match old.kind {
        WidgetKind::Memo => old.source.clone(),
        kind => normalize_source(kind, &widget.source)?,
    };
    let new = Widget {
        kind: old.kind,
        source,
        x: old.x,
        y: old.y,
        width: old.width,
        height: old.height,
        opacity: widget.opacity.clamp(0.1, 1.0),
        zoom: if widget.zoom.is_finite() { widget.zoom.clamp(0.25, 3.0) } else { 1.0 },
        offset_x: widget.offset_x.max(0),
        offset_y: widget.offset_y.max(0),
        slide_seconds: widget.slide_seconds.max(1),
        // data는 위젯 화면이 주인이므로 설정창이 가진 옛 값으로 덮어쓰지 않는다.
        data: old.data.clone(),
        ..widget
    };
    modify(&app, &new.id, |w| *w = new.clone());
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
    if !is_edit_mode(&app) {
        snap_to_ratio(&app, &id);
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

/// 메모 위젯이 입력 내용을 저장한다.
#[tauri::command]
pub async fn set_memo_text(app: AppHandle, id: String, text: String) -> Result<(), String> {
    modify(&app, &id, |w| {
        if w.kind == WidgetKind::Memo {
            w.source = text;
        }
    });
    persist_off_thread(app).await
}

/// 패널 위젯이 자기 내용(할 일 목록 등)을 저장한다.
#[tauri::command]
pub async fn set_widget_data(app: AppHandle, id: String, data: serde_json::Value) -> Result<(), String> {
    modify(&app, &id, |w| w.data = data);
    persist_off_thread(app).await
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
