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
/// 앱은 위젯이 없어도 빈 목록을 쓰므로, `widgets`가 아예 없으면 깨진 파일이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawConfig {
    widgets: Vec<serde_json::Value>,
    #[serde(default)]
    autostart_initialized: bool,
}

/// 따로 남긴 사본을 종류마다 몇 개까지 둘지.
const MAX_COPIES: usize = 5;
/// 읽지 못한 설정 파일이나 백업
const CORRUPT_NAME: &str = "widgets.json.corrupt";
/// 그때 남아 있던 온전한 백업
const GOOD_NAME: &str = "widgets.json.good";

/// 설정을 온전히 읽지 못했을 때 설정창에 알릴 내용. 주인이 확인할 때까지 파일로도 남긴다.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Recovery {
    pub message: String,
    /// 읽지 못한 원본을 따로 남긴 파일
    pub files: Vec<String>,
    /// 마지막으로 온전했던 백업을 따로 남긴 파일
    pub backups: Vec<String>,
    /// 원본을 따로 남기지 못했다. `preserve_original`이 성공하기 전에는 저장하면 안 된다.
    pub unpreserved: bool,
}

pub struct Loaded {
    pub config: Config,
    pub recovery: Option<Recovery>,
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
            Loaded { config: Config::default(), recovery: None }
        }
    }
}

pub fn save(app: &AppHandle, config: &Config) -> Result<(), String> {
    save_to(&path(app)?, config)
}

/// 읽지 못한 원본을 따로 남기고 그 파일들을 `recovery`에 적는다.
pub fn preserve_original(app: &AppHandle, recovery: &mut Recovery) -> Result<(), String> {
    preserve(&path(app)?, recovery).map_err(|e| format!("읽지 못한 설정 파일을 지키려고 저장하지 않았습니다: {e}"))
}

/// 주인이 알림을 봤으므로 다음 실행부터는 보이지 않게 한다. 남겨 둔 사본은 그대로 둔다.
pub fn clear_notice(app: &AppHandle) -> Result<(), String> {
    clear_notice_at(&path(app)?).map_err(|e| e.to_string())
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

/// 빠진 위젯 없이 모두 읽을 수 있는 파일인지.
fn is_intact(path: &Path) -> bool {
    matches!(read(path), Ok((_, 0)))
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("json.bak")
}

fn notice_path(path: &Path) -> PathBuf {
    path.with_extension("json.notice")
}

/// `이름-번호`로 남겨 둔 사본을 오래된 순서로 돌려준다. 번호가 없는 것은 0.7.2까지 쓰던 이름이라 가장 오래된 것으로 본다.
fn numbered_copies(dir: &Path, name: &str) -> io::Result<Vec<(u32, PathBuf)>> {
    let mut copies = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(rest) = file_name.to_str().and_then(|file| file.strip_prefix(name)) else {
            continue;
        };
        let number = if rest.is_empty() { Some(0) } else { rest.strip_prefix('-').and_then(|n| n.parse().ok()) };
        if let Some(number) = number {
            copies.push((number, entry.path()));
        }
    }
    copies.sort();
    Ok(copies)
}

/// 파일을 번호를 붙여 따로 남긴다. 개수를 넘으면 `keep`이 아닌 오래된 것부터 지운다. 파일이 없으면 남길 것도 없다.
fn keep_copy(original: &Path, name: &str, keep: &[String]) -> io::Result<Option<String>> {
    let bytes = match fs::read(original) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let dir = original.parent().unwrap_or(Path::new(""));
    let copies = numbered_copies(dir, name)?;
    // 저장하지 않고 껐다 켜기를 되풀이해도 같은 내용이 쌓이지 않게 한다.
    if let Some((_, same)) = copies.iter().find(|(_, copy)| fs::read(copy).is_ok_and(|old| old == bytes)) {
        return Ok(Some(same.display().to_string()));
    }
    let number = copies.last().map_or(1, |(last, _)| last + 1);
    let copy = dir.join(format!("{name}-{number}"));
    write_synced(File::create_new(&copy)?, &bytes).inspect_err(|_| {
        let _ = fs::remove_file(&copy);
    })?;
    let excess = (copies.len() + 1).saturating_sub(MAX_COPIES);
    for (_, old) in copies.iter().filter(|(_, copy)| !keep.contains(&copy.display().to_string())).take(excess) {
        if let Err(e) = fs::remove_file(old) {
            eprintln!("오래된 복구용 파일을 지우지 못했습니다: {e}");
        }
    }
    Ok(Some(copy.display().to_string()))
}

/// 읽지 못한 설정 파일·백업과 마지막으로 온전했던 백업을 따로 남기고, 주인이 볼 때까지 남을 알림을 적는다.
/// 백업은 위젯이 빠진 채로 두 번 저장하면 밀려나므로 사본이 있어야 한다.
fn preserve(path: &Path, recovery: &mut Recovery) -> io::Result<()> {
    fn add(list: &mut Vec<String>, files: Vec<String>) {
        for file in files {
            if !list.contains(&file) {
                list.push(file);
            }
        }
        list.retain(|file| Path::new(file).exists());
    }

    let backup = backup_path(path);
    let good = is_intact(&backup);
    let mut files = Vec::new();
    files.extend(keep_copy(path, CORRUPT_NAME, &[])?);
    if good {
        // 아직 보지 않은 알림이 여러 번 겹쳐도 처음 것은 지우지 않는다. 나중 것은 이미 위젯이 빠진 상태일 수 있다.
        let first = recovery.backups.first().cloned();
        let copy = keep_copy(&backup, GOOD_NAME, first.as_slice())?;
        add(&mut recovery.backups, copy.into_iter().collect());
    } else {
        let copy = keep_copy(&backup, CORRUPT_NAME, &files)?;
        files.extend(copy);
    }
    add(&mut recovery.files, files);
    recovery.unpreserved = false;
    replace(&notice_path(path), "notice.tmp", &serde_json::to_vec_pretty(recovery)?)
}

/// 주인이 아직 보지 않은 알림. 읽을 수 없어도 알릴 일이 있었다는 것은 남긴다.
fn read_notice(path: &Path) -> Option<Recovery> {
    let text = match fs::read_to_string(notice_path(path)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return None,
        result => result.unwrap_or_default(),
    };
    Some(serde_json::from_str(&text).unwrap_or_else(|_| Recovery {
        message: "지난번에 설정 파일을 온전히 읽지 못했어요.".into(),
        ..Recovery::default()
    }))
}

fn clear_notice_at(path: &Path) -> io::Result<()> {
    match fs::remove_file(notice_path(path)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn load_from(path: &Path) -> Loaded {
    let pending = read_notice(path);
    let backup = backup_path(path);
    let (config, message, restore) = match read(path) {
        Ok((config, 0)) => return Loaded { config, recovery: pending },
        // 다음 저장에서 건너뛴 위젯이 사라지므로 원본을 남긴다.
        Ok((config, skipped)) => (config, format!("설정 파일에서 위젯 {skipped}개를 읽지 못해 빼고 열었어요."), false),
        Err(error) => {
            let missing = error.kind() == ErrorKind::NotFound;
            if !missing {
                eprintln!("설정 파일을 읽지 못했습니다: {error}");
            }
            match read(&backup) {
                Ok((config, skipped)) => {
                    let mut message = format!(
                        "설정 파일{} 바로 전에 저장한 백업으로 되돌렸어요. 마지막 변경은 빠졌을 수 있어요.",
                        if missing { "이 없어져서" } else { "을 읽지 못해" }
                    );
                    if skipped > 0 {
                        message.push_str(&format!(" 백업에서도 위젯 {skipped}개는 읽지 못했어요."));
                    }
                    (config, message, true)
                }
                Err(e) if missing && e.kind() == ErrorKind::NotFound => {
                    return Loaded { config: Config::default(), recovery: pending };
                }
                // 파일이 있었으니 첫 실행이 아니다. 부팅 시 실행을 다시 켜고 빈 설정을 저장하는 일을 막는다.
                Err(_) => (
                    Config { autostart_initialized: true, ..Config::default() },
                    "설정 파일과 백업을 모두 읽지 못해 위젯 없이 시작했어요.".into(),
                    false,
                ),
            }
        }
    };
    let mut recovery = pending.unwrap_or_default();
    if !recovery.message.contains(&message) {
        if !recovery.message.is_empty() {
            recovery.message.push(' ');
        }
        recovery.message.push_str(&message);
    }
    if let Err(e) = preserve(path, &mut recovery) {
        eprintln!("읽지 못한 설정 파일을 따로 남기지 못했습니다: {e}");
        recovery.unpreserved = true;
    } else if restore {
        // 백업이 다음 저장에서 밀려나기 전에 원본부터 되돌려 놓는다.
        let restored = fs::read(&backup).and_then(|bytes| replace(path, "json.tmp", &bytes));
        if let Err(e) = restored {
            eprintln!("백업으로 설정 파일을 되돌리지 못했습니다: {e}");
        }
    }
    Loaded { config, recovery: Some(recovery) }
}

fn write_synced(mut file: File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

/// 옆의 임시 파일에 쓰고 디스크에 닿은 것까지 확인한 뒤 교체해서, 도중에 꺼져도 파일이 깨지지 않게 한다.
fn replace(path: &Path, tmp_extension: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(tmp_extension);
    write_synced(File::create(&tmp)?, bytes)?;
    fs::rename(&tmp, path)
}

fn save_to(path: &Path, config: &Config) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    // 온전하지 않은 파일로 멀쩡한 백업을 밀어내지 않는다.
    if is_intact(path) {
        let backed_up = fs::read(path).and_then(|bytes| replace(&backup_path(path), "bak.tmp", &bytes));
        if let Err(e) = backed_up {
            eprintln!("설정 백업을 만들지 못했습니다: {e}");
        }
    }
    replace(path, "json.tmp", text.as_bytes()).map_err(|e| e.to_string())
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
        assert!(loaded.recovery.is_none());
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
        assert_eq!(dir.read("widgets.json.corrupt-1"), text);
        assert_eq!(dir.read("widgets.json"), text);
        let recovery = loaded.recovery.unwrap();
        assert!(recovery.message.contains("2개"));
        assert_eq!(recovery.files, [dir.0.join("widgets.json.corrupt-1").display().to_string()]);
    }

    #[test]
    fn the_last_good_copy_survives_saves_and_restarts_until_the_notice_is_seen() {
        let dir = TempDir::new("partial");
        let good = document(&[entry("a", "memo"), entry("b", "memo")]);
        fs::write(dir.0.join("widgets.json.bak"), &good).unwrap();
        fs::write(dir.file(), document(&[entry("a", "memo"), json!({ "id": "b" })])).unwrap();
        let loaded = load_from(&dir.file());
        let copy = dir.0.join("widgets.json.good-1").display().to_string();
        assert_eq!(loaded.recovery.unwrap().backups, std::slice::from_ref(&copy));

        // 주인이 아무것도 하지 않아도 위젯이 열리며 여러 번 저장하고, 앱이 다시 시작할 수 있다.
        for _ in 0..3 {
            save_to(&dir.file(), &loaded.config).unwrap();
        }
        let restarted = load_from(&dir.file());
        assert_eq!(ids(&restarted.config), ["a"]);
        assert_eq!(restarted.recovery.unwrap().backups, std::slice::from_ref(&copy));

        // 알림을 보기 전에 또 깨지기를 되풀이해도 처음의 온전한 사본은 남는다.
        for n in 0..8 {
            fs::write(dir.0.join("widgets.json.bak"), document(&[entry(&format!("n{n}"), "memo")])).unwrap();
            fs::write(dir.file(), format!("{{ {n}")).unwrap();
            assert_eq!(load_from(&dir.file()).recovery.unwrap().backups[0], copy);
        }
        assert_eq!(dir.read("widgets.json.good-1"), good);
        assert_eq!(numbered_copies(&dir.0, GOOD_NAME).unwrap().len(), MAX_COPIES);

        clear_notice_at(&dir.file()).unwrap();
        assert!(load_from(&dir.file()).recovery.is_none());
        assert_eq!(dir.read("widgets.json.good-1"), good);
    }

    #[test]
    fn a_file_without_a_widget_list_is_corrupt() {
        let dir = TempDir::new("nolist");
        let backup = document(&[entry("a", "memo")]);
        for text in ["{}", r#"{"autostartInitialized":true}"#, r#"{"widgets":null}"#] {
            fs::write(dir.0.join("widgets.json.bak"), &backup).unwrap();
            fs::write(dir.file(), text).unwrap();
            // 이런 파일은 백업을 밀어내지도 못한다.
            save_to(&dir.file(), &Config::default()).unwrap();
            assert_eq!(dir.read("widgets.json.bak"), backup);

            fs::write(dir.file(), text).unwrap();
            let loaded = load_from(&dir.file());
            assert_eq!(ids(&loaded.config), ["a"], "{text}");
            assert!(loaded.recovery.is_some());
        }
    }

    #[test]
    fn an_intentionally_empty_list_is_kept_without_a_notice() {
        let dir = TempDir::new("empty");
        fs::write(dir.0.join("widgets.json.bak"), document(&[entry("a", "memo")])).unwrap();
        fs::write(dir.file(), r#"{"widgets":[]}"#).unwrap();
        let loaded = load_from(&dir.file());
        assert!(loaded.config.widgets.is_empty());
        assert!(loaded.recovery.is_none());
        save_to(&dir.file(), &loaded.config).unwrap();
        assert!(load_from(&dir.file()).recovery.is_none());
    }

    #[test]
    fn a_damaged_notice_is_still_a_notice() {
        let dir = TempDir::new("notice");
        fs::write(dir.file(), document(&[])).unwrap();
        fs::write(dir.0.join("widgets.json.notice"), "{").unwrap();
        assert!(!load_from(&dir.file()).recovery.unwrap().message.is_empty());
    }

    #[test]
    fn a_corrupt_file_is_restored_from_the_backup() {
        let dir = TempDir::new("restore");
        let backup = document(&[entry("a", "clock")]);
        fs::write(dir.file(), "{ broken").unwrap();
        fs::write(dir.0.join("widgets.json.bak"), &backup).unwrap();
        let loaded = load_from(&dir.file());
        assert_eq!(ids(&loaded.config), ["a"]);
        assert_eq!(dir.read("widgets.json.corrupt-1"), "{ broken");
        assert_eq!(dir.read("widgets.json"), backup);
        assert!(!loaded.recovery.unwrap().unpreserved);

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
        assert!(!loaded.recovery.unwrap().unpreserved);
        assert!(dir.0.join("widgets.json.corrupt-1").exists());
        assert_eq!(dir.read("widgets.json"), "");
    }

    #[test]
    fn a_missing_file_is_restored_from_the_backup() {
        let dir = TempDir::new("gone");
        fs::write(dir.0.join("widgets.json.bak"), document(&[entry("a", "memo")])).unwrap();
        let loaded = load_from(&dir.file());
        assert_eq!(ids(&loaded.config), ["a"]);
        assert!(loaded.recovery.unwrap().files.is_empty());
        assert_eq!(ids(&load_from(&dir.file()).config), ["a"]);
    }

    #[test]
    fn an_unusable_file_and_backup_are_both_kept_through_later_saves() {
        let dir = TempDir::new("both");
        fs::write(dir.file(), "{ main").unwrap();
        fs::write(dir.0.join("widgets.json.bak"), "{ backup").unwrap();
        let loaded = load_from(&dir.file());
        assert!(loaded.config.widgets.is_empty());
        assert_eq!(loaded.recovery.unwrap().files.len(), 2);
        // 저장 없이 다시 켜도 같은 내용이 또 쌓이지 않는다.
        assert_eq!(load_from(&dir.file()).recovery.unwrap().files.len(), 2);

        let (config, _) = parse(&document(&[entry("a", "memo")])).unwrap();
        save_to(&dir.file(), &config).unwrap();
        assert_eq!(dir.read("widgets.json.bak"), "{ backup");
        save_to(&dir.file(), &config).unwrap();
        assert_eq!(ids(&read(&dir.0.join("widgets.json.bak")).unwrap().0), ["a"]);
        assert_eq!(dir.read("widgets.json.corrupt-1"), "{ main");
        assert_eq!(dir.read("widgets.json.corrupt-2"), "{ backup");
        assert!(!dir.0.join("widgets.json.corrupt-3").exists());
    }

    #[test]
    fn repeated_corruption_keeps_distinct_copies_up_to_a_limit() {
        let dir = TempDir::new("bounded");
        fs::write(dir.0.join("widgets.json.corrupt"), "{ from 0.7.2").unwrap();
        fs::write(dir.file(), "{ 1").unwrap();
        load_from(&dir.file());
        assert_eq!(dir.read("widgets.json.corrupt"), "{ from 0.7.2");
        for n in 2..=7 {
            fs::write(dir.file(), format!("{{ {n}")).unwrap();
            load_from(&dir.file());
        }
        let copies: Vec<u32> = numbered_copies(&dir.0, CORRUPT_NAME).unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(copies, [3, 4, 5, 6, 7]);
        assert_eq!(dir.read("widgets.json.corrupt-7"), "{ 7");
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
