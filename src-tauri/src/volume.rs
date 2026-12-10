use crate::com;
use serde::Serialize;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL, COINIT_MULTITHREADED};

const NO_DEVICE: &str = "음량을 조절할 수 있는 장치가 없어요";

#[derive(Serialize, Debug, PartialEq)]
pub struct VolumeState {
    level: u8,
    muted: bool,
}

fn to_percent(scalar: f32) -> u8 {
    (scalar.clamp(0.0, 1.0) * 100.0).round() as u8
}

fn to_scalar(percent: u32) -> f32 {
    percent.min(100) as f32 / 100.0
}

// 기본 출력 장치는 부를 때마다 새로 찾아서, 장치를 바꿔도 따라간다.
fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
    }
}

fn read(volume: &IAudioEndpointVolume) -> windows::core::Result<VolumeState> {
    unsafe { Ok(VolumeState { level: to_percent(volume.GetMasterVolumeLevelScalar()?), muted: volume.GetMute()?.as_bool() }) }
}

fn get() -> Result<VolumeState, String> {
    let volume = endpoint().map_err(|_| NO_DEVICE.to_string())?;
    read(&volume).map_err(|e| e.to_string())
}

// 음소거 상태에서 슬라이더를 올리면 Windows 음량 창처럼 음소거를 푼다.
fn set_level(percent: u32) -> Result<VolumeState, String> {
    let volume = endpoint().map_err(|_| NO_DEVICE.to_string())?;
    unsafe {
        volume.SetMasterVolumeLevelScalar(to_scalar(percent), std::ptr::null()).map_err(|e| e.to_string())?;
        if percent > 0 && volume.GetMute().map_err(|e| e.to_string())?.as_bool() {
            volume.SetMute(false, std::ptr::null()).map_err(|e| e.to_string())?;
        }
    }
    read(&volume).map_err(|e| e.to_string())
}

fn set_mute(muted: bool) -> Result<VolumeState, String> {
    let volume = endpoint().map_err(|_| NO_DEVICE.to_string())?;
    unsafe { volume.SetMute(muted, std::ptr::null()) }.map_err(|e| e.to_string())?;
    read(&volume).map_err(|e| e.to_string())
}

// 변경은 알림을 받는 대신 위젯이 주기적으로 읽어서 따라간다.
// 알림은 콜백 객체와 메시지 루프가 있는 스레드를 계속 붙들어 두어야 하는데, 1초 간격 읽기는 그 비용이 없다.
#[tauri::command]
pub async fn get_volume() -> Result<VolumeState, String> {
    com::run_async(COINIT_MULTITHREADED, get).await.unwrap_or_else(|| Err(NO_DEVICE.to_string()))
}

#[tauri::command]
pub async fn set_volume(level: u32) -> Result<VolumeState, String> {
    com::run_async(COINIT_MULTITHREADED, move || set_level(level)).await.unwrap_or_else(|| Err(NO_DEVICE.to_string()))
}

#[tauri::command]
pub async fn set_muted(muted: bool) -> Result<VolumeState, String> {
    com::run_async(COINIT_MULTITHREADED, move || set_mute(muted)).await.unwrap_or_else(|| Err(NO_DEVICE.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_percent_and_scalar() {
        assert_eq!(to_scalar(0), 0.0);
        assert_eq!(to_scalar(50), 0.5);
        assert_eq!(to_scalar(100), 1.0);
        assert_eq!(to_scalar(250), 1.0, "levels above 100 are capped");
        assert_eq!(to_percent(0.0), 0);
        assert_eq!(to_percent(0.5), 50);
        assert_eq!(to_percent(1.0), 100);
        assert_eq!(to_percent(0.286), 29, "rounds to the nearest percent");
        assert_eq!(to_percent(0.284), 28);
        assert_eq!(to_percent(1.2), 100);
        assert_eq!(to_percent(-0.1), 0);
    }

    #[test]
    fn every_percent_survives_a_round_trip() {
        for p in 0..=100u32 {
            assert_eq!(to_percent(to_scalar(p)) as u32, p);
        }
    }

    // 이 PC에 출력 장치가 없을 수도 있으므로, 읽히면 값이 범위 안이고 없으면 장치 없음 메시지여야 한다.
    #[test]
    fn reads_the_default_device_or_reports_none() {
        match com::run(COINIT_MULTITHREADED, get).expect("thread failed") {
            Ok(state) => {
                println!("level {} muted {}", state.level, state.muted);
                assert!(state.level <= 100);
            }
            Err(message) => assert_eq!(message, NO_DEVICE),
        }
    }
}
