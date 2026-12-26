use crate::config::{Widget, WidgetKind};
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub(crate) fn open(target: &str) -> Result<(), String> {
    // 풀 스레드가 아닌 일회용 스레드에서 COM을 초기화하고 끝나기 전에 해제한다.
    // 다른 명령이 쓰는 스레드의 아파트에는 영향을 주지 않는다.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let result = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL) };
    if com {
        unsafe { CoUninitialize() };
    }
    // ShellExecute는 32보다 큰 값을 돌려주면 성공이다.
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("열 수 없어요".into())
    }
}

/// 대상을 검사하지 않고 연다. 부르는 쪽이 먼저 걸러야 한다.
/// 화면에서 부르는 명령은 `command::open_target`이고, 이 함수는 뉴스처럼 주소를 직접 검사한 쪽이 쓴다.
pub async fn open_target(target: String) -> Result<(), String> {
    let target = target.trim().to_string();
    if target.is_empty() {
        return Err("열 수 없어요".into());
    }
    let (tx, rx) = tauri::async_runtime::channel(1);
    std::thread::spawn(move || {
        let _ = tx.blocking_send(open(&target));
    });
    let mut rx = rx;
    rx.recv().await.unwrap_or_else(|| Err("열 수 없어요".into()))
}

pub mod command {
    use crate::widgets::AppState;
    use tauri::{AppHandle, Manager};

    /// 설정에 등록된 바로가기나 '최근 파일' 폴더 안의 파일만 연다.
    #[tauri::command]
    pub async fn open_target(app: AppHandle, target: String) -> Result<(), String> {
        let target = target.trim().to_string();
        let widgets = app.state::<AppState>().config.lock().unwrap().widgets.clone();
        let downloads = app.path().download_dir().ok();
        let checked = target.clone();
        let allowed = tauri::async_runtime::spawn_blocking(move || {
            super::is_allowed(&widgets, downloads.as_deref(), &checked)
        })
        .await
        .unwrap_or(false);
        if !allowed {
            return Err("허용되지 않은 대상이에요".into());
        }
        super::open_target(target).await
    }
}

/// 바로가기에 직접 등록했더라도 열지 않는 주소 방식.
const BLOCKED_SCHEMES: [&str; 4] = ["javascript", "vbscript", "ms-msdt", "search-ms"];

fn is_allowed(widgets: &[Widget], downloads: Option<&Path>, target: &str) -> bool {
    let scheme = target.split_once(':').map_or("", |(scheme, _)| scheme.trim());
    if target.is_empty() || BLOCKED_SCHEMES.iter().any(|blocked| scheme.eq_ignore_ascii_case(blocked)) {
        return false;
    }
    widgets.iter().any(|w| is_launcher_item(w, target)) || is_recent_file(widgets, downloads, target)
}

fn is_launcher_item(w: &Widget, target: &str) -> bool {
    w.kind == WidgetKind::Launcher
        && w.options["items"].as_array().is_some_and(|items| {
            items.iter().any(|item| item["target"].as_str().is_some_and(|t| t.trim() == target))
        })
}

fn is_recent_file(widgets: &[Widget], downloads: Option<&Path>, target: &str) -> bool {
    let mut folders = widgets.iter().filter(|w| w.kind == WidgetKind::RecentFiles).peekable();
    if folders.peek().is_none() {
        return false;
    }
    let Some(file) = Path::new(target).canonicalize().ok().filter(|file| file.is_file()) else {
        return false;
    };
    folders.any(|w| {
        recent_folder(w, downloads)
            .and_then(|dir| dir.canonicalize().ok())
            .is_some_and(|dir| file.parent() == Some(dir.as_path()))
    })
}

/// `recentfiles`가 목록을 만드는 폴더와 같아야 한다: 비어 있으면 다운로드, 파일 경로면 그 파일이 든 폴더.
fn recent_folder(w: &Widget, downloads: Option<&Path>) -> Option<PathBuf> {
    let folder = w.options["folder"].as_str().unwrap_or_default().trim().trim_matches('"').trim();
    if folder.is_empty() {
        return downloads.map(Path::to_path_buf);
    }
    let path = Path::new(folder);
    if path.is_file() {
        return path.parent().map(Path::to_path_buf);
    }
    Some(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn widget(kind: &str, options: serde_json::Value) -> Widget {
        serde_json::from_value(json!({
            "id": "a", "name": "a", "kind": kind, "source": "",
            "x": 0, "y": 0, "width": 1, "height": 1, "opacity": 1.0,
            "layer": "desktop", "locked": false, "clickThrough": false, "visible": true,
            "options": options
        }))
        .unwrap()
    }

    #[test]
    fn only_registered_shortcuts_open() {
        let widgets = [widget(
            "launcher",
            json!({ "items": [{ "target": " https://example.com " }, { "target": "JavaScript:alert(1)" }, {}] }),
        )];
        assert!(is_allowed(&widgets, None, "https://example.com"));
        for bad in ["", "https://example.org", "JavaScript:alert(1)", "calc.exe"] {
            assert!(!is_allowed(&widgets, None, bad), "{bad} must be rejected");
        }
        assert!(!is_allowed(&[widget("launcher", json!(null))], None, "https://example.com"));
    }

    #[test]
    fn recent_files_open_only_inside_the_configured_folder() {
        let root = std::env::temp_dir().join(format!("deskwidget-launcher-{}", std::process::id()));
        let (inside, nested, outside) = (root.join("in"), root.join("in").join("sub"), root.join("out"));
        for dir in [&inside, &nested, &outside] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("a.txt"), "").unwrap();
        }
        let target = |path: PathBuf| path.to_str().unwrap().to_string();
        let configured = [widget("recentfiles", json!({ "folder": inside.to_str().unwrap() }))];
        let empty = [widget("recentfiles", json!({ "folder": "" }))];

        assert!(is_allowed(&configured, None, &target(inside.join("a.txt"))));
        assert!(is_allowed(&empty, Some(&inside), &target(inside.join("a.txt"))));
        assert!(!is_allowed(&configured, None, &target(nested.join("a.txt"))));
        assert!(!is_allowed(&configured, None, &target(outside.join("a.txt"))));
        assert!(!is_allowed(&configured, None, &target(inside.join("..").join("out").join("a.txt"))));
        assert!(!is_allowed(&configured, None, &target(inside.join("missing.txt"))));
        assert!(!is_allowed(&[], Some(&inside), &target(inside.join("a.txt"))));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
