use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum WidgetKind {
    Web,
    /// 움직이는 사진 또는 동영상 파일 하나
    Image,
    /// 폴더 안의 사진을 차례로 보여준다. source는 폴더 경로.
    Slideshow,
    Clock,
    /// source가 메모 내용이다.
    Memo,
    // 아래는 패널 위젯: 화면은 src/widgets/kinds/<종류>.js가 그리고, 앱은 options와 data만 보관한다.
    Calendar,
    Dday,
    Todo,
    Timer,
    WorldClock,
    Weather,
    System,
    Launcher,
    Media,
    AirQuality,
    Sun,
    Habit,
    Network,
    RecycleBin,
    Volume,
    RecentFiles,
    News,
}

impl WidgetKind {
    /// 패널 위젯이면 기본 이름을 돌려준다.
    pub fn panel_name(self) -> Option<&'static str> {
        Some(match self {
            Self::Calendar => "달력",
            Self::Dday => "디데이",
            Self::Todo => "할 일",
            Self::Timer => "타이머",
            Self::WorldClock => "세계 시계",
            Self::Weather => "날씨",
            Self::System => "PC 상태",
            Self::Launcher => "바로가기",
            Self::Media => "지금 재생 중",
            Self::AirQuality => "미세먼지",
            Self::Sun => "일출·일몰",
            Self::Habit => "습관 체크",
            Self::Network => "네트워크 속도",
            Self::RecycleBin => "휴지통",
            Self::Volume => "음량",
            Self::RecentFiles => "최근 파일",
            Self::News => "뉴스",
            _ => return None,
        })
    }
}

fn default_zoom() -> f64 {
    1.0
}

fn default_slide_seconds() -> u32 {
    10
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    /// 바탕화면에 고정: 다른 창 아래에 깔리고 Win+D에도 남는다.
    Desktop,
    /// 항상 위
    Top,
}

/// 위치와 크기는 가상 화면 기준 물리 픽셀(여러 모니터 공통 좌표)이다.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Widget {
    pub id: String,
    pub name: String,
    pub kind: WidgetKind,
    pub source: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub opacity: f64,
    pub layer: Layer,
    pub locked: bool,
    pub click_through: bool,
    pub visible: bool,
    /// 웹 위젯을 모바일 브라우저로 위장해 모바일 페이지를 받는다.
    #[serde(default)]
    pub mobile: bool,
    /// 웹 위젯 확대 배율(1.0 = 100%).
    #[serde(default = "default_zoom")]
    pub zoom: f64,
    /// 웹 위젯 잘라 보기: 페이지를 이 폭(페이지 px)으로 그린다. 0이면 위젯 폭.
    #[serde(default)]
    pub page_width: u32,
    /// 웹 위젯 잘라 보기: 페이지의 이 지점(페이지 px)이 위젯 왼쪽 위에 오게 한다.
    #[serde(default)]
    pub offset_x: i32,
    #[serde(default)]
    pub offset_y: i32,
    /// 웹 위젯 자동 새로고침 간격(분). 0이면 끔.
    #[serde(default)]
    pub refresh_minutes: u32,
    /// 모서리 둥글기(물리 픽셀). 0이면 각진 모서리.
    #[serde(default)]
    pub radius: u32,
    /// 슬라이드쇼 사진 전환 간격(초).
    #[serde(default = "default_slide_seconds")]
    pub slide_seconds: u32,
    /// 패널 위젯: 설정창에서 고르는 값.
    #[serde(default)]
    pub options: serde_json::Value,
    /// 패널 위젯: 위젯 화면이 직접 저장하는 내용(할 일 목록 등).
    #[serde(default)]
    pub data: serde_json::Value,
}

#[derive(Serialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub widgets: Vec<Widget>,
    pub autostart_initialized: bool,
}

/// 위젯 하나를 읽지 못해도 나머지는 살리도록, 위젯은 값 그대로 받아 하나씩 해석한다.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RawConfig {
    widgets: Vec<serde_json::Value>,
    autostart_initialized: bool,
}

pub struct Loaded {
    pub config: Config,
    /// 읽지 못한 원본을 따로 남기지도 못했다. `preserve_original`이 성공하기 전에는 저장하면 안 된다.
    pub unpreserved: bool,
}

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|dir| dir.join("widgets.json"))
        .map_err(|e| e.to_string())
}

pub fn load(app: &AppHandle) -> Loaded {
    match path(app) {
        Ok(path) => load_from(&path),
        Err(e) => {
            eprintln!("설정 폴더를 찾지 못했습니다: {e}");
            Loaded { config: Config::default(), unpreserved: false }
        }
    }
}

pub fn save(app: &AppHandle, config: &Config) -> Result<(), String> {
    save_to(&path(app)?, config)
}

pub fn preserve_original(app: &AppHandle) -> Result<(), String> {
    preserve(&path(app)?).map_err(|e| format!("읽지 못한 설정 파일을 지키려고 저장하지 않았습니다: {e}"))
}

/// 설정과 함께, 읽지 못해 건너뛴 위젯 수를 돌려준다.
fn parse(text: &str) -> serde_json::Result<(Config, usize)> {
    let raw: RawConfig = serde_json::from_str(text)?;
    let total = raw.widgets.len();
    let widgets: Vec<Widget> = raw
        .widgets
        .into_iter()
        .filter_map(|value| match serde_json::from_value(value) {
            Ok(widget) => Some(widget),
            Err(e) => {
                eprintln!("읽을 수 없는 위젯을 건너뜁니다: {e}");
                None
            }
        })
        .collect();
    let skipped = total - widgets.len();
    Ok((Config { widgets, autostart_initialized: raw.autostart_initialized }, skipped))
}

fn read(path: &Path) -> io::Result<(Config, usize)> {
    Ok(parse(&fs::read_to_string(path)?)?)
}

/// 지금 설정 파일을 widgets.json.corrupt로 복사해 둔다. 원본이 없으면 지킬 것도 없다.
fn preserve(path: &Path) -> io::Result<()> {
    match fs::copy(path, path.with_extension("json.corrupt")) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn load_from(path: &Path) -> Loaded {
    let error = match read(path) {
        Ok((config, skipped)) => {
            // 다음 저장에서 건너뛴 위젯이 사라지므로 원본을 남긴다.
            let unpreserved = skipped > 0 && preserve(path).is_err();
            return Loaded { config, unpreserved };
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Loaded { config: Config::default(), unpreserved: false };
        }
        Err(e) => e,
    };
    eprintln!("설정 파일을 읽지 못했습니다: {error}");
    let unpreserved = preserve(path).is_err();
    let backup = path.with_extension("json.bak");
    match read(&backup) {
        Ok((config, _)) => {
            // 다음 저장이 깨진 파일을 백업에 덮어쓰지 않도록 원본부터 되돌려 놓는다.
            if !unpreserved {
                let restored = fs::read(&backup)
                    .and_then(|bytes| write_tmp(path, &bytes))
                    .and_then(|tmp| fs::rename(tmp, path));
                if let Err(e) = restored {
                    eprintln!("백업으로 설정 파일을 되돌리지 못했습니다: {e}");
                }
            }
            Loaded { config, unpreserved }
        }
        // 파일이 있었으니 첫 실행이 아니다. 부팅 시 실행을 다시 켜고 빈 설정을 저장하는 일을 막는다.
        Err(_) => Loaded {
            config: Config { autostart_initialized: true, ..Config::default() },
            unpreserved,
        },
    }
}

/// 옆의 임시 파일에 쓰고 디스크에 닿은 것까지 확인한다. 부르는 쪽이 원본과 교체한다.
fn write_tmp(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let tmp = path.with_extension("json.tmp");
    let mut file = File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(tmp)
}

/// 임시 파일에 쓴 뒤 교체해서, 저장 도중 꺼져도 설정 파일이 깨지지 않게 한다.
fn save_to(path: &Path, config: &Config) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    let tmp = write_tmp(path, text.as_bytes()).map_err(|e| e.to_string())?;
    match fs::copy(path, path.with_extension("json.bak")) {
        Err(e) if e.kind() != ErrorKind::NotFound => eprintln!("설정 백업을 만들지 못했습니다: {e}"),
        _ => {}
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("deskwidget-config-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("widgets.json")
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.join(name)).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry(id: &str, kind: &str) -> serde_json::Value {
        json!({
            "id": id, "name": id, "kind": kind, "source": "",
            "x": 1, "y": 2, "width": 300, "height": 200, "opacity": 1.0,
            "layer": "desktop", "locked": false, "clickThrough": false, "visible": true
        })
    }

    fn document(entries: &[serde_json::Value]) -> String {
        json!({ "widgets": entries, "autostartInitialized": true }).to_string()
    }

    fn ids(config: &Config) -> Vec<&str> {
        config.widgets.iter().map(|w| w.id.as_str()).collect()
    }

    #[test]
    fn a_missing_file_means_a_first_run() {
        let dir = TempDir::new("missing");
        let loaded = load_from(&dir.file());
        assert!(loaded.config.widgets.is_empty());
        assert!(!loaded.config.autostart_initialized);
        assert!(!loaded.unpreserved);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn unknown_and_broken_widgets_are_skipped_but_the_original_is_kept() {
        let dir = TempDir::new("tolerant");
        let text = document(&[entry("a", "clock"), entry("b", "hologram"), json!({ "id": "c" }), entry("d", "memo")]);
        fs::write(dir.file(), &text).unwrap();
        let loaded = load_from(&dir.file());
        assert_eq!(ids(&loaded.config), ["a", "d"]);
        assert!(loaded.config.autostart_initialized);
        assert_eq!(dir.read("widgets.json.corrupt"), text);
        assert_eq!(dir.read("widgets.json"), text);
    }

    #[test]
    fn a_corrupt_file_is_restored_from_the_backup() {
        let dir = TempDir::new("restore");
        let backup = document(&[entry("a", "clock")]);
        fs::write(dir.file(), "{ broken").unwrap();
        fs::write(dir.0.join("widgets.json.bak"), &backup).unwrap();
        let loaded = load_from(&dir.file());
        assert_eq!(ids(&loaded.config), ["a"]);
        assert_eq!(dir.read("widgets.json.corrupt"), "{ broken");
        assert_eq!(dir.read("widgets.json"), backup);

        save_to(&dir.file(), &Config::default()).unwrap();
        assert_eq!(dir.read("widgets.json.bak"), backup);
    }

    #[test]
    fn a_corrupt_file_without_a_backup_is_kept_and_is_not_a_first_run() {
        let dir = TempDir::new("corrupt");
        fs::write(dir.file(), "").unwrap();
        let loaded = load_from(&dir.file());
        assert!(loaded.config.widgets.is_empty());
        assert!(loaded.config.autostart_initialized);
        assert!(!loaded.unpreserved);
        assert!(dir.0.join("widgets.json.corrupt").exists());
        assert_eq!(dir.read("widgets.json"), "");
    }

    #[test]
    fn saving_keeps_the_previous_file_as_a_backup() {
        let dir = TempDir::new("backup");
        let (first, _) = parse(&document(&[entry("a", "clock")])).unwrap();
        save_to(&dir.file(), &first).unwrap();
        assert!(!dir.0.join("widgets.json.bak").exists());
        let previous = dir.read("widgets.json");

        let (second, _) = parse(&document(&[entry("b", "memo")])).unwrap();
        save_to(&dir.file(), &second).unwrap();
        assert_eq!(dir.read("widgets.json.bak"), previous);
        assert_eq!(ids(&load_from(&dir.file()).config), ["b"]);
        assert!(!dir.0.join("widgets.json.tmp").exists());
    }
}
