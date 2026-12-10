use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT};

// 풀 스레드가 아닌 일회용 스레드에서 COM을 초기화하고 끝나기 전에 해제한다.
// 명령을 돌리는 풀 스레드의 아파트는 바뀌지 않는다.
pub(crate) fn run<T: Send + 'static>(mode: COINIT, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    std::thread::spawn(move || {
        let com = unsafe { CoInitializeEx(None, mode) }.is_ok();
        let out = work();
        if com {
            unsafe { CoUninitialize() };
        }
        out
    })
    .join()
    .ok()
}

pub(crate) async fn run_async<T: Send + 'static>(mode: COINIT, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tauri::async_runtime::spawn_blocking(move || run(mode, work)).await.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};

    // 호출한 스레드가 MTA여도 작업은 자기 스레드에서 요청한 아파트로 돌고, 호출한 스레드의 아파트는 그대로다.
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
