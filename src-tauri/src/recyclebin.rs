use crate::com;
use crate::units::{scale, Amount, SIZE_UNITS};
use serde::Serialize;
use windows::core::PCWSTR;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHQUERYRBINFO,
};

const READ_ERROR: &str = "휴지통을 읽지 못했어요";

#[derive(Serialize)]
pub struct RecycleBin {
    items: u64,
    size: Amount,
}

fn query() -> Result<RecycleBin, String> {
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // 루트를 비우면 모든 드라이브의 휴지통을 합쳐서 돌려준다.
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.map_err(|_| READ_ERROR.to_string())?;
    let (items, bytes) = (info.i64NumItems, info.i64Size);
    Ok(RecycleBin { items: items.max(0) as u64, size: scale(bytes.max(0) as f64, &SIZE_UNITS) })
}

// 확인 창, 진행 창, 소리는 모두 끈다. 확인은 위젯이 이미 받았다.
fn empty() -> Result<(), String> {
    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    if unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags) }.is_ok() {
        return Ok(());
    }
    // 이미 비어 있으면 오류를 돌려주는 Windows 버전이 있어, 실제로 비었는지 다시 확인한다.
    match query() {
        Ok(bin) if bin.items == 0 => Ok(()),
        _ => Err("휴지통을 비우지 못했어요".to_string()),
    }
}

#[tauri::command]
pub async fn get_recycle_bin() -> Result<RecycleBin, String> {
    com::run_async(COINIT_APARTMENTTHREADED, query).await.unwrap_or_else(|| Err(READ_ERROR.to_string()))
}

#[tauri::command]
pub async fn empty_recycle_bin() -> Result<(), String> {
    com::run_async(COINIT_APARTMENTTHREADED, empty)
        .await
        .unwrap_or_else(|| Err("휴지통을 비우지 못했어요".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 비우기는 되돌릴 수 없으므로 시험하지 않고, 읽기만 확인한다.
    #[test]
    fn reads_the_bin_without_changing_it() {
        let bin = com::run(COINIT_APARTMENTTHREADED, query).expect("thread failed").expect("query failed");
        println!("items {} size {} {}", bin.items, bin.size.value, bin.size.unit);
        assert!(bin.size.value.parse::<f64>().is_ok());
        assert!(SIZE_UNITS.contains(&bin.size.unit));
    }
}
