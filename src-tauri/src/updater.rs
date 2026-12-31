//! 자동 업데이트. GitHub Releases의 latest.json에서 새 버전을 확인하고, 물어본 뒤 설치한다.

use crate::menu::ask;
use crate::widgets::Closing;
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::{Error as UpdaterError, UpdaterExt};

const TITLE: &str = "DeskWidget 업데이트";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(20);
const CHECK_TIMEOUT: Duration = Duration::from_secs(25);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckState {
    Idle,
    Auto,
    Manual,
}

static STATE: Mutex<CheckState> = Mutex::new(CheckState::Idle);

/// 확인이 어떻게 끝나든 다음 확인을 할 수 있게 되돌린다.
struct CheckGuard<'a> {
    state: &'a Mutex<CheckState>,
    active: bool,
}

impl<'a> CheckGuard<'a> {
    fn begin(state: &'a Mutex<CheckState>, manual: bool) -> Option<Self> {
        let mut current = state.lock().unwrap_or_else(|e| e.into_inner());
        match *current {
            CheckState::Idle => {
                *current = if manual { CheckState::Manual } else { CheckState::Auto };
                Some(Self { state, active: true })
            }
            CheckState::Auto if manual => {
                *current = CheckState::Manual;
                None
            }
            CheckState::Auto | CheckState::Manual => None,
        }
    }

    /// 수동 요청이 아니면 여기서 곧바로 대기 상태로 풀어, 직후에 들어오는 수동 클릭이 무시되지 않게 한다.
    fn should_notify_or_finish(&mut self) -> bool {
        let mut current = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *current == CheckState::Manual {
            true
        } else {
            *current = CheckState::Idle;
            self.active = false;
            false
        }
    }
}

impl Drop for CheckGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = CheckState::Idle;
        }
    }
}

/// 일시적인 네트워크·CDN 응답 실패만 재시도하고, 서명 불일치나 설정 오류는 즉시 실패시킨다.
fn is_retryable(error: &UpdaterError) -> bool {
    matches!(
        error,
        UpdaterError::Reqwest(_) | UpdaterError::Network(_) | UpdaterError::ReleaseNotFound
    )
}

async fn sleep(duration: Duration) {
    if duration.is_zero() {
        return;
    }
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(duration)).await;
}

async fn retry_transient<T, F, Fut>(delays: &[Duration], mut op: F) -> Result<T, UpdaterError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, UpdaterError>>,
{
    let mut step = 0;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) if is_retryable(&err) && step < delays.len() => {
                sleep(delays[step]).await;
                step += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// `manual`이면 트레이에서 직접 누른 경우라 "최신 버전"·오류도 알려준다.
/// 이미 확인 중이면 새로 시작하지 않는다.
pub fn check(app: AppHandle, manual: bool) {
    let Some(mut guard) = CheckGuard::begin(&STATE, manual) else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        let mut confirmed = false;
        if let Err(e) = run(&app, &mut guard, &mut confirmed).await {
            // 설치를 누른 뒤의 실패는 자동 확인이었더라도 알린다.
            if confirmed || guard.should_notify_or_finish() {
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

async fn run(app: &AppHandle, guard: &mut CheckGuard<'_>, confirmed: &mut bool) -> Result<(), String> {
    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .configure_client(|client| client.connect_timeout(CONNECT_TIMEOUT).read_timeout(READ_TIMEOUT))
        .build()
        .map_err(|e| e.to_string())?;
    let update = retry_transient(&RETRY_DELAYS, || updater.check())
        .await
        .map_err(|e| e.to_string())?;
    let Some(mut update) = update else {
        if guard.should_notify_or_finish() {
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

    // tauri-plugin-updater는 빌더 timeout을 Update로 복사하지 않아 다운로드 제한을 따로 건다.
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let bytes = retry_transient(&RETRY_DELAYS, || update.download(|_, _| {}, || {}))
        .await
        .map_err(|e| e.to_string())?;
    // 내려받는 동안 적은 내용까지 저장하고, 설치가 시작될 때까지 위젯을 잠가 둔다. 설치하지 않으면 `closing`이 버려지며 풀린다.
    let closing = Closing::begin(app).ok_or("앱을 종료하는 중입니다.")?;
    if let Err(e) = closing.save().await {
        let question = app
            .dialog()
            .message(format!("마지막 변경 내용을 저장하지 못했습니다. 지금 설치하면 사라질 수 있습니다.\n\n{e}"))
            .title(TITLE)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom("설치".into(), "취소".into()));
        if !ask(question).await {
            return Ok(());
        }
    }
    // Windows에서는 설치 프로그램을 띄운 뒤 앱이 종료되고, 설치가 끝나면 다시 실행된다.
    if let Err(e) = update.install(bytes) {
        // 플러그인이 창과 트레이 아이콘을 먼저 정리한 뒤라, 앱을 다시 시작해야 화면이 돌아온다.
        let message = app
            .dialog()
            .message(format!("업데이트를 설치하지 못했습니다. 지금 버전으로 다시 시작합니다.\n\n{e}"))
            .title(TITLE)
            .kind(MessageDialogKind::Error);
        ask(message).await;
    }
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn transient_errors_retry_and_succeed() {
        let attempts = AtomicUsize::new(0);
        let result = tauri::async_runtime::block_on(retry_transient(
            &[Duration::ZERO, Duration::ZERO],
            || {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    match n {
                        0 => Err(UpdaterError::ReleaseNotFound),
                        1 => Err(UpdaterError::Network("status 503".into())),
                        _ => Ok("0.7.2"),
                    }
                }
            },
        ));
        assert_eq!(result.unwrap(), "0.7.2");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn non_retryable_errors_stop_immediately() {
        let attempts = AtomicUsize::new(0);
        let result: Result<(), UpdaterError> = tauri::async_runtime::block_on(retry_transient(
            &[Duration::ZERO, Duration::ZERO],
            || {
                attempts.fetch_add(1, Ordering::SeqCst);
                async {
                    Err(UpdaterError::SignedVersionMismatch {
                        signed: "0.7.0".into(),
                        announced: "0.7.1".into(),
                    })
                }
            },
        ));
        assert!(matches!(result, Err(UpdaterError::SignedVersionMismatch { .. })));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn retry_stops_after_exhausting_delays() {
        let attempts = AtomicUsize::new(0);
        let result: Result<(), UpdaterError> = tauri::async_runtime::block_on(retry_transient(
            &[Duration::ZERO, Duration::ZERO],
            || {
                attempts.fetch_add(1, Ordering::SeqCst);
                async { Err(UpdaterError::ReleaseNotFound) }
            },
        ));
        assert!(matches!(result, Err(UpdaterError::ReleaseNotFound)));
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn guard_upgrades_auto_to_manual_and_releases_cleanly() {
        let state = Mutex::new(CheckState::Idle);
        let mut auto = CheckGuard::begin(&state, false).expect("first check starts");
        assert!(CheckGuard::begin(&state, false).is_none());
        assert!(CheckGuard::begin(&state, true).is_none());
        assert!(auto.should_notify_or_finish());
        drop(auto);
        assert_eq!(*state.lock().unwrap(), CheckState::Idle);

        let mut silent = CheckGuard::begin(&state, false).expect("restarts after drop");
        assert!(!silent.should_notify_or_finish());
        // silent가 drop되기 전에 새 수동 확인이 시작돼도 덮어쓰지 않아야 한다.
        let manual = CheckGuard::begin(&state, true).expect("manual starts immediately");
        drop(silent);
        assert_eq!(*state.lock().unwrap(), CheckState::Manual);
        drop(manual);
        assert_eq!(*state.lock().unwrap(), CheckState::Idle);
    }
}
