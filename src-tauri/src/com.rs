use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP};

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Worker {
    jobs: Sender<Job>,
    // STA 스레드는 메시지를 기다리며 잠들기 때문에, 작업을 넣은 뒤 깨워야 한다.
    wake: Option<u32>,
}

// 작업 하나가 패닉해도 스레드는 남는다. 응답 채널이 버려지므로 호출한 쪽은 None을 받는다.
fn execute(job: Job) {
    let _ = catch_unwind(AssertUnwindSafe(job));
}

fn spawn_mta() -> Worker {
    let (jobs, queue) = channel::<Job>();
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        queue.into_iter().for_each(execute);
    });
    Worker { jobs, wake: None }
}

// STA는 메시지를 처리하지 않으면 다른 아파트의 호출과 브로드캐스트가 멈추므로, 쉬는 동안 메시지 루프를 돈다.
fn sta_loop(queue: Receiver<Job>, ready: Sender<u32>) {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let mut msg = MSG::default();
    // 스레드 ID를 알리기 전에 메시지 큐를 만들어야 PostThreadMessageW가 유실되지 않는다.
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    let _ = ready.send(unsafe { GetCurrentThreadId() });
    loop {
        // 작업 중의 모달 루프가 깨우기 메시지를 삼킬 수 있어, 잠들기 전에 큐를 모두 비운다.
        while let Ok(job) = queue.try_recv() {
            execute(job);
        }
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
            break;
        }
        unsafe { DispatchMessageW(&msg) };
    }
}

fn spawn_sta() -> Worker {
    let (jobs, queue) = channel::<Job>();
    let (ready, id) = channel();
    std::thread::spawn(move || sta_loop(queue, ready));
    Worker { jobs, wake: id.recv().ok() }
}

// 아파트별 전용 스레드 하나씩을 처음 쓸 때 만들고 계속 쓴다.
// 명령을 돌리는 풀 스레드의 아파트는 바뀌지 않는다.
fn dispatch(mode: COINIT, job: Job) {
    static MTA: OnceLock<Worker> = OnceLock::new();
    static STA: OnceLock<Worker> = OnceLock::new();
    let worker = if mode.0 & COINIT_APARTMENTTHREADED.0 != 0 { STA.get_or_init(spawn_sta) } else { MTA.get_or_init(spawn_mta) };
    if worker.jobs.send(job).is_ok() {
        if let Some(thread) = worker.wake {
            let _ = unsafe { PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0)) };
        }
    }
}

// 작업 안에서 다시 run을 부르면 같은 스레드를 기다리게 되므로 부르지 않는다.
#[allow(dead_code)]
pub(crate) fn run<T: Send + 'static>(mode: COINIT, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (reply, result) = channel();
    dispatch(mode, Box::new(move || {
        let _ = reply.send(work());
    }));
    result.recv().ok()
}

pub(crate) async fn run_async<T: Send + 'static>(mode: COINIT, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (reply, mut result) = tauri::async_runtime::channel(1);
    dispatch(mode, Box::new(move || {
        let _ = reply.try_send(work());
    }));
    result.recv().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::CoUninitialize;

    // 호출한 스레드가 MTA여도 작업은 전용 스레드에서 요청한 아파트로 돌고, 호출한 스레드의 아파트는 그대로다.
    #[test]
    fn work_runs_in_its_own_apartment_and_leaves_the_caller_alone() {
        assert!(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
        let inner = run(COINIT_APARTMENTTHREADED, || unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) });
        assert_eq!(inner.expect("work did not finish"), RPC_E_CHANGED_MODE);
        assert!(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
        unsafe {
            CoUninitialize();
            CoUninitialize();
        }
    }
}
