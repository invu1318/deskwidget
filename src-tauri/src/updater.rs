//! 자동 업데이트. GitHub Releases의 latest.json에서 새 버전을 확인하고, 물어본 뒤 설치한다.

use crate::menu::ask;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

const TITLE: &str = "DeskWidget 업데이트";

static CHECKING: AtomicBool = AtomicBool::new(false);
/// 진행 중인 확인의 결과를 사용자가 기다린다. 자동 확인 도중에 트레이에서 눌러도 결과를 알려 준다.
static MANUAL: AtomicBool = AtomicBool::new(false);

/// 확인이 어떻게 끝나든 다음 확인을 할 수 있게 되돌린다.
struct Checking;

impl Drop for Checking {
    fn drop(&mut self) {
        MANUAL.store(false, Ordering::SeqCst);
        CHECKING.store(false, Ordering::SeqCst);
    }
}

/// `manual`이면 트레이에서 직접 누른 경우라 "최신 버전"·오류도 알려준다.
/// 이미 확인 중이면 새로 시작하지 않는다.
pub fn check(app: AppHandle, manual: bool) {
    if manual {
        MANUAL.store(true, Ordering::SeqCst);
    }
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let checking = Checking;
    tauri::async_runtime::spawn(async move {
        let _checking = checking;
        let mut confirmed = false;
        if let Err(e) = run(&app, &mut confirmed).await {
            // 설치를 누른 뒤의 실패는 자동 확인이었더라도 알린다.
            if confirmed || MANUAL.load(Ordering::SeqCst) {
                let failed = if confirmed { "업데이트를 설치하지 못했습니다." } else { "업데이트를 확인하지 못했습니다." };
                let message = app
                    .dialog()
                    .message(format!("{failed}\n\n{e}"))
                    .title(TITLE)
                    .kind(MessageDialogKind::Error);
                ask(message).await;
            }
        }
    });
}

async fn run(app: &AppHandle, confirmed: &mut bool) -> Result<(), String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    let Some(update) = update else {
        if MANUAL.load(Ordering::SeqCst) {
            let message = app
                .dialog()
                .message(format!("최신 버전입니다. (현재 {})", app.package_info().version))
                .title(TITLE);
            ask(message).await;
        }
        return Ok(());
    };

    let notes = update.body.clone().filter(|b| !b.trim().is_empty()).map(|b| format!("\n\n{b}")).unwrap_or_default();
    let question = app
        .dialog()
        .message(format!(
            "새 버전 {}이(가) 있습니다. (현재 {}){notes}\n\n지금 설치할까요? 설치 후 앱이 다시 시작됩니다.",
            update.version, update.current_version
        ))
        .title(TITLE)
        .buttons(MessageDialogButtons::OkCancelCustom("설치".into(), "나중에".into()));
    if !ask(question).await {
        return Ok(());
    }
    *confirmed = true;

    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
    crate::widgets::persist(app)?;
    // Windows에서는 설치 프로그램을 띄운 뒤 앱이 종료되고, 설치가 끝나면 다시 실행된다.
    update.install(bytes).map_err(|e| e.to_string())?;
    app.restart();
}
