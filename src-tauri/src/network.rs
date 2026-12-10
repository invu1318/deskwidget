use crate::units::{scale, Amount, RATE_UNITS};
use serde::Serialize;
use std::time::{Duration, Instant};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2};

// 속도를 재는 구간. 호출마다 구간의 처음과 끝을 직접 읽어서,
// 여러 위젯이 동시에 불러도 서로의 측정값을 가로채지 않는다.
const WINDOW: Duration = Duration::from_millis(500);

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const FLAG_HARDWARE: u8 = 1 << 0;
const FLAG_FILTER: u8 = 1 << 1;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Counters {
    luid: u64,
    received: u64,
    sent: u64,
}

#[derive(Serialize)]
pub struct NetworkSpeed {
    down: Amount,
    up: Amount,
}

// 실제 어댑터만 센다. 가상 어댑터(Hyper-V, VPN 등)와 필터 드라이버가 만든 사본은
// 같은 트래픽을 한 번 더 세게 되고, 루프백은 네트워크 트래픽이 아니다.
fn is_real_adapter(if_type: u32, flags: u8) -> bool {
    if_type != IF_TYPE_SOFTWARE_LOOPBACK && flags & FLAG_HARDWARE != 0 && flags & FLAG_FILTER == 0
}

fn sample() -> Option<Vec<Counters>> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    unsafe { GetIfTable2(&mut table) }.ok().ok()?;
    if table.is_null() {
        return None;
    }
    // Table은 길이 1로 선언된 배열이지만 실제로는 NumEntries개가 이어져 있다.
    // 배열을 빌려 만든 포인터는 첫 원소까지만 쓸 수 있으므로, 할당 전체에서 포인터를 만든다.
    let rows = unsafe { std::slice::from_raw_parts(std::ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(), (*table).NumEntries as usize) };
    let counters = rows
        .iter()
        .filter(|row| is_real_adapter(row.Type, row.InterfaceAndOperStatusFlags._bitfield))
        .map(|row| Counters { luid: unsafe { row.InterfaceLuid.Value }, received: row.InOctets, sent: row.OutOctets })
        .collect();
    unsafe { FreeMibTable(table as *const _) };
    Some(counters)
}

// 어댑터별로 늘어난 바이트를 더한다. 구간 안에 생기거나 사라진 어댑터와
// 값이 되돌아간 카운터는 음수가 되지 않도록 그 어댑터만 건너뛴다.
fn bytes_between(before: &[Counters], after: &[Counters]) -> (u64, u64) {
    after
        .iter()
        .filter_map(|a| before.iter().find(|b| b.luid == a.luid).map(|b| (a, b)))
        .fold((0, 0), |(down, up), (a, b)| (down + a.received.saturating_sub(b.received), up + a.sent.saturating_sub(b.sent)))
}

fn speed() -> Option<NetworkSpeed> {
    let before = sample()?;
    let start = Instant::now();
    std::thread::sleep(WINDOW);
    let after = sample()?;
    let secs = start.elapsed().as_secs_f64();
    let (down, up) = bytes_between(&before, &after);
    Some(NetworkSpeed { down: scale(down as f64 / secs, &RATE_UNITS), up: scale(up as f64 / secs, &RATE_UNITS) })
}

#[tauri::command]
pub async fn get_network_speed() -> Result<NetworkSpeed, String> {
    tauri::async_runtime::spawn_blocking(speed)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "네트워크 정보를 읽지 못했어요".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    const TUNNEL: u32 = 131;

    fn c(luid: u64, received: u64, sent: u64) -> Counters {
        Counters { luid, received, sent }
    }

    #[test]
    fn counts_only_real_adapters() {
        assert!(is_real_adapter(ETHERNET, FLAG_HARDWARE));
        assert!(is_real_adapter(WIFI, FLAG_HARDWARE));
        assert!(!is_real_adapter(IF_TYPE_SOFTWARE_LOOPBACK, FLAG_HARDWARE));
        assert!(!is_real_adapter(ETHERNET, 0), "virtual adapter");
        assert!(!is_real_adapter(TUNNEL, 0), "tunnel");
        assert!(!is_real_adapter(ETHERNET, FLAG_HARDWARE | FLAG_FILTER), "filter copy of a real adapter");
    }

    #[test]
    fn sums_the_growth_of_every_adapter() {
        let before = [c(1, 1_000, 200), c(2, 5_000, 0)];
        let after = [c(1, 1_600, 260), c(2, 5_400, 30)];
        assert_eq!(bytes_between(&before, &after), (1_000, 90));
    }

    #[test]
    fn a_vanished_new_or_reset_adapter_does_not_distort_the_total() {
        let before = [c(1, 1_000, 100), c(2, 9_000, 900), c(3, 50_000, 50_000)];
        // 1은 그대로, 2는 사라짐, 3은 카운터가 되돌아감, 4는 새로 생김
        let after = [c(1, 1_500, 100), c(3, 10, 10), c(4, 7_000, 7_000)];
        assert_eq!(bytes_between(&before, &after), (500, 0));
    }

    // 동시에 재도 서로의 표본을 가로채지 않고 둘 다 읽는다.
    #[test]
    fn overlapping_readings_both_succeed() {
        let other = std::thread::spawn(speed);
        let mine = speed();
        let theirs = other.join().unwrap();
        for s in [mine, theirs] {
            let s = s.expect("network reading failed");
            println!("down {} {} up {} {}", s.down.value, s.down.unit, s.up.value, s.up.unit);
            assert!(s.down.unit.ends_with("/s") && s.up.unit.ends_with("/s"));
        }
    }
}
