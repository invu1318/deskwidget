//! '바탕화면에 고정' 처리. 창의 소유자를 바탕화면(Progman)으로 바꾸면
//! Win+D(바탕화면 보기)에도 숨겨지지 않고, 맨 아래로 내려 다른 창 뒤에 깔리게 한다.

/// 자석 정렬 대상인 다른 위젯들의 `[왼쪽, 위, 오른쪽, 아래]`(물리 픽셀)를 돌려준다.
pub type SnapTargets = Box<dyn Fn() -> Vec<[i32; 4]> + Send>;

#[cfg(windows)]
mod imp {
    use super::SnapTargets;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateRoundRectRgn, DeleteObject, GetMonitorInfoW, GetWindowRgnBox, MonitorFromRect, SetWindowRgn,
        MONITORINFO, MONITOR_DEFAULTTONEAREST, RGN_ERROR,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SHQueryUserNotificationState, SetWindowSubclass,
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, FindWindowW, GetMessageW, GetWindowLongW, GetWindowRect, KillTimer,
        RegisterWindowMessageW, SetTimer, SetWindowLongPtrW, SetWindowLongW, SetWindowPos, GWLP_HWNDPARENT,
        GWL_STYLE, HWND_BOTTOM, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_MOVING, WM_NCACTIVATE, WM_NCDESTROY, WM_NCPAINT, WM_SETICON, WM_SETTEXT, WM_TIMER,
        WS_VISIBLE,
    };

    /// 이 거리(물리 픽셀) 안으로 들어오면 가장자리에 붙는다.
    const SNAP_RANGE: i32 = 12;
    const SNAP_SUBCLASS_ID: usize = 1;
    const CAPTION_SUBCLASS_ID: usize = 2;
    const RESTART_SUBCLASS_ID: usize = 3;
    const DESKTOP_TIMER_ID: usize = 1;
    const DESKTOP_POLL_MS: u32 = 500;
    const WM_NCUAHDRAWCAPTION: u32 = 0xAE;
    const WM_NCUAHDRAWFRAME: u32 = 0xAF;

    /// 창 영역(둥근 모서리)이 있는 창은 DWM 대신 Windows가 옛 방식 제목 표시줄을 창 위쪽에 그린다.
    /// 반투명 위젯에서는 그게 비쳐 보이므로, 영역이 있는 동안 제목 표시줄을 그리는 처리를 막는다.
    /// 창을 만든 스레드(메인 스레드)에서 불러야 한다.
    pub fn hide_caption(hwnd: isize) {
        unsafe {
            let _ = SetWindowSubclass(HWND(hwnd as _), Some(caption_proc), CAPTION_SUBCLASS_ID, 0);
        }
    }

    unsafe extern "system" fn caption_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        // 영역이 없는 창은 DWM이 그리므로 그대로 둔다. 막으면 오히려 DWM이 기본 테두리를 그린다.
        let mut bounds = RECT::default();
        if msg != WM_NCDESTROY && GetWindowRgnBox(hwnd, &mut bounds) == RGN_ERROR {
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        match msg {
            WM_NCPAINT | WM_NCUAHDRAWCAPTION | WM_NCUAHDRAWFRAME => LRESULT(0),
            // lParam -1: 활성 상태만 바꾸고 비클라이언트 영역은 다시 그리지 않는다.
            WM_NCACTIVATE => DefSubclassProc(hwnd, msg, wparam, LPARAM(-1)),
            // 제목을 바꿀 때도 제목 표시줄을 그리므로, 그동안만 보이지 않는 창으로 표시한다.
            WM_SETTEXT | WM_SETICON => {
                let style = GetWindowLongW(hwnd, GWL_STYLE);
                let visible = style & WS_VISIBLE.0 as i32 != 0;
                if visible {
                    SetWindowLongW(hwnd, GWL_STYLE, style & !(WS_VISIBLE.0 as i32));
                }
                let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                if visible {
                    SetWindowLongW(hwnd, GWL_STYLE, GetWindowLongW(hwnd, GWL_STYLE) | WS_VISIBLE.0 as i32);
                }
                result
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(caption_proc), CAPTION_SUBCLASS_ID);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }

    /// 창 모서리를 둥글게 자른다. 창 크기가 바뀌면 다시 불러야 한다.
    pub fn set_radius(hwnd: isize, width: u32, height: u32, radius: u32) {
        let radius = radius.min(width.min(height) / 2);
        unsafe {
            let region = (radius > 0).then(|| {
                let diameter = (radius * 2) as i32;
                CreateRoundRectRgn(0, 0, width as i32 + 1, height as i32 + 1, diameter, diameter)
            });
            // 성공하면 영역 핸들은 창이 가져가고, 실패하면 여전히 우리 것이라 직접 지운다.
            if SetWindowRgn(HWND(hwnd as _), region, true) == 0 {
                if let Some(region) = region {
                    let _ = DeleteObject(region.into());
                }
            }
        }
    }

    /// 창을 이 위치·크기(물리 픽셀)에 한 번에 놓는다. 따로 옮기고 크기를 바꾸면 중간 사각형이 다른 모니터에 걸칠 수 있다.
    /// 놓은 자리가 배율이 다른 모니터면 tao가 WM_DPICHANGED에서 크기를 배율만큼 바꾸므로, 새 배율에서 한 번 더 놓는다.
    /// 그 자리는 이미 창이 속한 모니터라 배율이 다시 바뀌지 않는다. 창을 만든 스레드(메인 스레드)에서 불러야 한다.
    pub fn place(hwnd: isize, x: i32, y: i32, width: i32, height: i32) {
        let hwnd = HWND(hwnd as _);
        let target = RECT { left: x, top: y, right: x + width, bottom: y + height };
        for _ in 0..2 {
            unsafe {
                let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() || rect == target {
                break;
            }
        }
    }

    /// 전체화면 앱(게임, 전체화면 영상, 발표 모드)이 떠 있는지 Windows에 묻는다.
    pub fn fullscreen_active() -> bool {
        unsafe { SHQueryUserNotificationState() }.is_ok_and(|state| {
            state == QUNS_BUSY || state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE
        })
    }

    /// 창을 끌 때 화면 작업 영역과 다른 위젯의 가장자리에 붙게 한다.
    /// 창을 만든 스레드(메인 스레드)에서 불러야 한다.
    pub fn enable_snap(hwnd: isize, targets: SnapTargets) {
        let data = Box::into_raw(Box::new(targets));
        unsafe {
            if !SetWindowSubclass(HWND(hwnd as _), Some(snap_proc), SNAP_SUBCLASS_ID, data as usize).as_bool() {
                drop(Box::from_raw(data));
            }
        }
    }

    fn snap_delta(start: i32, end: i32, edges: &[i32]) -> i32 {
        edges
            .iter()
            .flat_map(|edge| [edge - start, edge - end])
            .filter(|delta| delta.abs() <= SNAP_RANGE)
            .min_by_key(|delta| delta.abs())
            .unwrap_or(0)
    }

    unsafe extern "system" fn snap_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        match msg {
            // 끄는 동안 Windows가 제안한 위치(lparam의 RECT)를 붙는 위치로 고친다.
            WM_MOVING => {
                let rect = &mut *(lparam.0 as *mut RECT);
                let targets = &*(data as *const SnapTargets);
                let (mut xs, mut ys) = (Vec::new(), Vec::new());
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
                    xs.extend([info.rcWork.left, info.rcWork.right]);
                    ys.extend([info.rcWork.top, info.rcWork.bottom]);
                }
                for [left, top, right, bottom] in targets() {
                    xs.extend([left, right]);
                    ys.extend([top, bottom]);
                }
                let dx = snap_delta(rect.left, rect.right, &xs);
                let dy = snap_delta(rect.top, rect.bottom, &ys);
                rect.left += dx;
                rect.right += dx;
                rect.top += dy;
                rect.bottom += dy;
                DefSubclassProc(hwnd, msg, wparam, lparam);
                return LRESULT(1);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(snap_proc), SNAP_SUBCLASS_ID);
                drop(Box::from_raw(data as *mut SnapTargets));
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    pub fn set_pinned(hwnd: isize, pinned: bool) {
        unsafe {
            let hwnd = HWND(hwnd as _);
            let owner = if pinned {
                FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or_default()
            } else {
                HWND::default()
            };
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
        }
        if pinned {
            push_bottom(hwnd);
        }
    }

    pub fn push_bottom(hwnd: isize) {
        unsafe {
            let _ = SetWindowPos(
                HWND(hwnd as _),
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 탐색기가 다시 시작되면 바탕화면(Progman) 창도 새로 생겨 고정이 풀린다. 그때 `on_restart`를 전용 스레드에서 부른다.
    pub fn watch_explorer(on_restart: impl Fn() + Send + 'static) {
        std::thread::spawn(move || unsafe {
            // TaskbarCreated는 최상위 창에만 오므로 메시지 전용 창이 아니라 숨은 보통 창을 만든다.
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            );
            let hwnd = match window {
                Ok(hwnd) => hwnd,
                Err(e) => {
                    eprintln!("탐색기 재시작을 지켜볼 창을 만들지 못했습니다: {e}");
                    return;
                }
            };
            let message = RegisterWindowMessageW(w!("TaskbarCreated"));
            if message == 0 {
                return;
            }
            let _ = SetWindowSubclass(hwnd, Some(restart_proc), RESTART_SUBCLASS_ID, message as usize);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                if msg.message == WM_TIMER && msg.wParam.0 == DESKTOP_TIMER_ID {
                    if FindWindowW(w!("Progman"), PCWSTR::null()).is_ok() {
                        let _ = KillTimer(Some(hwnd), DESKTOP_TIMER_ID);
                        on_restart();
                    }
                } else {
                    DispatchMessageW(&msg);
                }
            }
        });
    }

    /// 작업 표시줄이 바탕화면 창보다 먼저 생길 수 있어, 바탕화면 창이 나타날 때까지 타이머로 확인하게 한다.
    unsafe extern "system" fn restart_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        taskbar_created: usize,
    ) -> LRESULT {
        if msg as usize == taskbar_created {
            SetTimer(Some(hwnd), DESKTOP_TIMER_ID, DESKTOP_POLL_MS, None);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn set_pinned(_hwnd: isize, _pinned: bool) {}
    pub fn push_bottom(_hwnd: isize) {}
    pub fn set_radius(_hwnd: isize, _width: u32, _height: u32, _radius: u32) {}
    pub fn fullscreen_active() -> bool {
        false
    }
    pub fn enable_snap(_hwnd: isize, _targets: super::SnapTargets) {}
    pub fn hide_caption(_hwnd: isize) {}
    pub fn place(_hwnd: isize, _x: i32, _y: i32, _width: i32, _height: i32) {}
    pub fn watch_explorer(_on_restart: impl Fn() + Send + 'static) {}
}

pub use imp::{
    enable_snap, fullscreen_active, hide_caption, place, push_bottom, set_pinned, set_radius, watch_explorer,
};
