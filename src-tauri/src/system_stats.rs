use serde::Serialize;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

// 비교할 표본이 없을 때만 기다리는 구간.
const WARMUP: Duration = Duration::from_millis(250);
// 이보다 빨리 다시 부르면(여러 위젯) 구간이 너무 짧으므로 직전 결과를 돌려준다.
const MIN_INTERVAL: Duration = Duration::from_millis(200);
// 이보다 오래된 표본과 비교하면 지금 값이 아니라 긴 평균이 된다.
const MAX_AGE: Duration = Duration::from_secs(30);

struct Last<S, R> {
    sample: S,
    at: Instant,
    value: R,
}

// 직전 표본과 비교해 변화율을 구한다. 표본 읽기까지 잠금 안에서 해서 순서가 뒤바뀌지 않는다.
pub(crate) struct Sampler<S, R> {
    last: Mutex<Option<Last<S, R>>>,
}

impl<S, R: Clone> Sampler<S, R> {
    pub(crate) const fn new() -> Self {
        Sampler { last: Mutex::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Last<S, R>>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // 바깥 None은 쓸 만한 직전 표본이 없다는 뜻이다.
    fn from_last(&self, take: fn() -> Option<S>, rate: fn(&S, &S, f64) -> Option<R>) -> Option<Option<R>> {
        let mut guard = self.lock();
        let last = guard.as_mut()?;
        let age = last.at.elapsed();
        if age < MIN_INTERVAL {
            return Some(Some(last.value.clone()));
        }
        if age > MAX_AGE {
            return None;
        }
        let Some(sample) = take() else { return Some(None) };
        let at = Instant::now();
        let value = rate(&last.sample, &sample, at.duration_since(last.at).as_secs_f64());
        if let Some(value) = &value {
            *last = Last { sample, at, value: value.clone() };
        }
        Some(value)
    }

    // rate의 마지막 인자는 두 표본 사이의 초.
    pub(crate) async fn measure(&self, take: fn() -> Option<S>, rate: fn(&S, &S, f64) -> Option<R>) -> Option<R> {
        if let Some(value) = self.from_last(take, rate) {
            return value;
        }
        let before = take()?;
        let start = Instant::now();
        delay(WARMUP).await;
        let mut guard = self.lock();
        // 기다리는 동안 다른 호출이 먼저 채웠으면 그 결과를 쓴다.
        if let Some(last) = guard.as_ref().filter(|last| last.at.elapsed() < MIN_INTERVAL) {
            return Some(last.value.clone());
        }
        let sample = take()?;
        let at = Instant::now();
        let value = rate(&before, &sample, at.duration_since(start).as_secs_f64())?;
        *guard = Some(Last { sample, at, value: value.clone() });
        Some(value)
    }
}

// tokio가 직접 의존성이 아니라 타이머를 쓸 수 없어, 잠깐 사는 스레드가 채널을 닫는 것을 기다린다.
async fn delay(duration: Duration) {
    let (done, mut wait) = tauri::async_runtime::channel::<()>(1);
    std::thread::spawn(move || {
        std::thread::sleep(duration);
        drop(done);
    });
    wait.recv().await;
}

#[derive(Serialize)]
pub struct Usage {
    used: u64,
    total: u64,
}

// 읽지 못한 항목은 null로 보내고, 화면에서 그 줄만 오류로 표시한다.
#[derive(Serialize)]
pub struct SystemStats {
    cpu: Option<f64>,
    memory: Option<Usage>,
    disk: Option<Usage>,
}

fn ticks(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

// (전체, 유휴) CPU 시간. 커널 시간에는 유휴 시간이 포함되어 있다.
fn cpu_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some((ticks(kernel) + ticks(user), ticks(idle)))
}

fn cpu_rate(before: &(u64, u64), after: &(u64, u64), _secs: f64) -> Option<f64> {
    let total = after.0.checked_sub(before.0).filter(|t| *t > 0)?;
    let idle = after.1.saturating_sub(before.1).min(total);
    Some((total - idle) as f64 * 100.0 / total as f64)
}

async fn cpu_percent() -> Option<f64> {
    static CPU: Sampler<(u64, u64), f64> = Sampler::new();
    CPU.measure(cpu_times, cpu_rate).await
}

fn memory() -> Option<Usage> {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut mem) }.ok()?;
    (mem.ullTotalPhys > 0).then(|| Usage {
        used: mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys),
        total: mem.ullTotalPhys,
    })
}

fn disk() -> Option<Usage> {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let root: Vec<u16> = format!("{drive}\\").encode_utf16().chain(Some(0)).collect();
    let (mut total, mut free) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), Some(&mut free)) }.ok()?;
    (total > 0).then(|| Usage { used: total.saturating_sub(free), total })
}

#[tauri::command]
pub async fn get_system_stats() -> SystemStats {
    let cpu = cpu_percent().await;
    tauri::async_runtime::spawn_blocking(move || SystemStats { cpu, memory: memory(), disk: disk() })
        .await
        .unwrap_or(SystemStats { cpu, memory: None, disk: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 동시에 측정해도 둘 다 제대로 된 값을 얻는다.
    #[test]
    fn overlapping_cpu_readings_are_both_valid() {
        let other = std::thread::spawn(|| tauri::async_runtime::block_on(cpu_percent()));
        let mine = tauri::async_runtime::block_on(cpu_percent());
        let theirs = other.join().unwrap();
        println!("cpu {mine:?} {theirs:?}");
        for v in [mine, theirs] {
            assert!((0.0..=100.0).contains(&v.expect("cpu reading failed")));
        }
    }

    #[test]
    fn an_immediate_second_reading_reuses_the_result() {
        static COUNTER: Sampler<Instant, f64> = Sampler::new();
        let read = || tauri::async_runtime::block_on(COUNTER.measure(|| Some(Instant::now()), |_, _, secs| Some(secs)));
        let first = read().unwrap();
        assert!(first >= WARMUP.as_secs_f64());
        assert_eq!(read(), Some(first));
    }
}
