use serde::Serialize;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::{Error, RuntimeType, HRESULT};
use windows_future::{AsyncOperationCompletedHandler, IAsyncOperation};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

// 비동기 호출 하나를 기다리는 최대 시간과, 명령이 작업 스레드의 응답을 기다리는 최대 시간.
const STEP_TIMEOUT: Duration = Duration::from_secs(2);
const REPLY_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Serialize, Default, Clone)]
pub struct MediaInfo {
    active: bool,
    title: String,
    artist: String,
    playing: bool,
}

enum Request {
    // 시각은 호출한 쪽이 기다리기를 그만두는 때.
    Read(Instant, Sender<MediaInfo>),
    Control(String, Sender<Result<(), String>>),
}

// HRESULT_FROM_WIN32(ERROR_TIMEOUT)
fn timeout_error() -> Error {
    Error::new(HRESULT(0x800705B4_u32 as i32), "media request timed out")
}

// join()은 끝날 때까지 무한정 기다리므로, 완료 알림을 기다리다 시간이 지나면 취소한다.
fn wait<T: RuntimeType + 'static>(op: &IAsyncOperation<T>) -> windows::core::Result<T> {
    let (done, finished) = sync_channel(1);
    op.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
        let _ = done.try_send(());
        Ok(())
    }))?;
    if finished.recv_timeout(STEP_TIMEOUT).is_err() {
        let _ = op.Cancel();
        return Err(timeout_error());
    }
    op.GetResults()
}

fn current(manager: &mut Option<Manager>) -> windows::core::Result<Session> {
    if let Some(cached) = manager {
        match cached.GetCurrentSession() {
            // 세션이 없을 때는 성공 코드의 빈 오류가 온다. 실패 코드라면 관리자를 새로 받는다.
            Err(e) if e.code().is_err() => *manager = None,
            result => return result,
        }
    }
    let fresh = wait(&Manager::RequestAsync()?)?;
    manager.insert(fresh).GetCurrentSession()
}

fn with_session<T>(manager: &mut Option<Manager>, work: impl FnOnce(Session) -> windows::core::Result<T>) -> windows::core::Result<T> {
    let result = current(manager).and_then(work);
    if matches!(&result, Err(e) if e.code().is_err()) {
        *manager = None;
    }
    result
}

fn read(session: Session) -> windows::core::Result<MediaInfo> {
    let props = wait(&session.TryGetMediaPropertiesAsync()?)?;
    Ok(MediaInfo {
        active: true,
        title: props.Title()?.to_string(),
        artist: props.Artist()?.to_string(),
        playing: session.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing,
    })
}

fn control(session: Session, action: &str) -> windows::core::Result<()> {
    match action {
        "prev" => wait(&session.TrySkipPreviousAsync()?)?,
        "next" => wait(&session.TrySkipNextAsync()?)?,
        _ => wait(&session.TryTogglePlayPauseAsync()?)?,
    };
    Ok(())
}

// 조작은 밀린 읽기보다 먼저 처리하고, 쌓인 읽기는 한 번만 읽어 함께 답한다.
fn serve(rx: Receiver<Request>) {
    let mut manager = None;
    while let Ok(first) = rx.recv() {
        let mut next = Some(first);
        let mut reads = Vec::new();
        let mut controls = VecDeque::new();
        loop {
            for request in next.take().into_iter().chain(rx.try_iter()) {
                match request {
                    Request::Read(deadline, reply) => reads.push((deadline, reply)),
                    Request::Control(action, reply) => controls.push_back((action, reply)),
                }
            }
            let Some((action, reply)) = controls.pop_front() else { break };
            let done = with_session(&mut manager, |session| control(session, &action));
            let _ = reply.send(done.map_err(|e| e.to_string()));
        }
        // 이미 포기한 호출만 남았다면 읽지 않는다.
        reads.retain(|(deadline, _)| Instant::now() < *deadline);
        if reads.is_empty() {
            continue;
        }
        // 재생 중인 세션이 없거나 시간이 초과되면 오류 대신 active=false를 돌려준다.
        let info = with_session(&mut manager, read).unwrap_or_default();
        for (_, reply) in reads {
            let _ = reply.send(info.clone());
        }
    }
}

// WinRT 호출은 이 전용 스레드에서만 실행한다. 스레드를 직접 만들어 MTA로 초기화하므로
// 다른 명령이 COM을 어떻게 초기화했는지와 상관없이 아파트가 항상 올바르다.
fn worker() -> &'static Sender<Request> {
    static WORKER: OnceLock<Sender<Request>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            serve(rx);
        });
        tx
    })
}

#[tauri::command]
pub async fn get_media_info() -> MediaInfo {
    tauri::async_runtime::spawn_blocking(|| {
        let (tx, rx) = channel();
        if worker().send(Request::Read(Instant::now() + REPLY_TIMEOUT, tx)).is_err() {
            return MediaInfo::default();
        }
        rx.recv_timeout(REPLY_TIMEOUT).unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
pub async fn media_control(action: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (tx, rx) = channel();
        worker().send(Request::Control(action, tx)).map_err(|e| e.to_string())?;
        rx.recv_timeout(REPLY_TIMEOUT).map_err(|_| "미디어 앱이 응답하지 않아요".to_string())?
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    // 바로가기 열기가 한 번 있었어도 미디어 요청은 제한 시간 안에 응답해야 한다.
    #[test]
    fn read_answers_after_launcher_open() {
        assert!(crate::launcher::open("C:\\이 경로는 없어요\\x.exe").is_err());
        let (tx, rx) = channel();
        worker().send(Request::Read(Instant::now() + REPLY_TIMEOUT, tx)).unwrap();
        let info = rx.recv_timeout(REPLY_TIMEOUT).expect("worker did not answer");
        println!("active={} title={:?} artist={:?} playing={}", info.active, info.title, info.artist, info.playing);
    }
}
