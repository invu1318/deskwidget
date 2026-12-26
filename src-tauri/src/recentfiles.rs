use crate::com;
use serde::Serialize;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::System::Com::{CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const MAX_COUNT: usize = 100;

#[derive(Serialize, Debug)]
pub struct RecentFile {
    name: String,
    path: String,
    // 밀리초 단위 UNIX 시각
    time: u64,
}

fn downloads_dir() -> Option<PathBuf> {
    let raw = unsafe { SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) }.ok()?;
    let path = unsafe { raw.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
    path.map(PathBuf::from)
}

// 탐색기의 '경로로 복사'는 따옴표를 붙이므로 함께 걷어 낸다.
fn unquote(folder: &str) -> &str {
    folder.trim().trim_matches('"').trim()
}

fn downloads_or_error(dir: Option<PathBuf>) -> Result<PathBuf, String> {
    dir.ok_or_else(|| "다운로드 폴더를 찾지 못했어요".to_string())
}

// 비어 있으면 다운로드 폴더. 파일 경로가 들어오면 그 파일이 든 폴더를 쓴다.
fn resolve_folder(folder: &str) -> Result<PathBuf, String> {
    let folder = unquote(folder);
    if folder.is_empty() {
        return downloads_or_error(downloads_dir());
    }
    let path = PathBuf::from(folder);
    if path.is_file() {
        return path.parent().map(Path::to_path_buf).ok_or_else(|| "폴더를 찾을 수 없어요".to_string());
    }
    Ok(path)
}

// 받거나 복사해 온 파일은 수정 시각이 오래되어도 생성 시각이 새것이라, 둘 중 늦은 쪽을 쓴다.
fn recency(modified: Option<SystemTime>, created: Option<SystemTime>) -> Option<u64> {
    let latest = modified.into_iter().chain(created).max()?;
    Some(latest.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64))
}

fn list(folder: &str, count: usize) -> Result<Vec<RecentFile>, String> {
    scan(&resolve_folder(folder)?, count)
}

fn scan(dir: &Path, count: usize) -> Result<Vec<RecentFile>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "폴더를 찾을 수 없어요".to_string(),
        std::io::ErrorKind::NotADirectory => "폴더가 아니에요".to_string(),
        _ => "폴더를 읽을 수 없어요".to_string(),
    })?;
    let mut files: Vec<RecentFile> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            let hidden = meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0;
            if !meta.is_file() || hidden {
                return None;
            }
            let time = recency(meta.modified().ok(), meta.created().ok())?;
            Some(RecentFile {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: entry.path().to_string_lossy().into_owned(),
                time,
            })
        })
        .collect();
    files.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.name.cmp(&b.name)));
    files.truncate(count.clamp(1, MAX_COUNT));
    Ok(files)
}

#[tauri::command]
pub async fn list_recent_files(folder: String, count: u32) -> Result<Vec<RecentFile>, String> {
    // COM은 다운로드 폴더를 물어볼 때만 필요하다. 느릴 수 있는 폴더 훑기는 STA 스레드를 붙들지 않는다.
    let downloads = if unquote(&folder).is_empty() {
        Some(downloads_or_error(com::run_async(COINIT_APARTMENTTHREADED, downloads_dir).await.flatten())?)
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || match downloads {
        Some(dir) => scan(&dir, count as usize),
        None => list(&folder, count as usize),
    })
    .await
    .unwrap_or_else(|_| Err("폴더를 읽을 수 없어요".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{File, FileTimes};
    use std::os::windows::fs::FileTimesExt;
    use std::time::Duration;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!("deskwidget-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        fn file(&self, name: &str, secs_ago: u64) {
            let file = File::create(self.0.join(name)).unwrap();
            let when = SystemTime::now() - Duration::from_secs(secs_ago);
            file.set_times(FileTimes::new().set_modified(when).set_created(when)).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(files: &[RecentFile]) -> Vec<&str> {
        files.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn lists_newest_files_first_up_to_the_count() {
        let dir = TempDir::new("order");
        dir.file("old.txt", 5_000);
        dir.file("newest.txt", 10);
        dir.file("middle.txt", 600);
        std::fs::create_dir(dir.0.join("a-folder")).unwrap();
        let all = list(dir.0.to_str().unwrap(), 10).unwrap();
        assert_eq!(names(&all), ["newest.txt", "middle.txt", "old.txt"]);
        let two = list(dir.0.to_str().unwrap(), 2).unwrap();
        assert_eq!(names(&two), ["newest.txt", "middle.txt"]);
        assert_eq!(two[0].path, dir.0.join("newest.txt").to_string_lossy());
    }

    #[test]
    fn a_new_copy_of_an_old_file_counts_as_recent() {
        let dir = TempDir::new("created");
        dir.file("edited.txt", 3_000);
        let copied = File::create(dir.0.join("copied.txt")).unwrap();
        copied
            .set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(90_000)))
            .unwrap();
        let files = list(dir.0.to_str().unwrap(), 10).unwrap();
        assert_eq!(names(&files), ["copied.txt", "edited.txt"]);
    }

    #[test]
    fn hidden_and_system_files_are_skipped() {
        let dir = TempDir::new("hidden");
        dir.file("shown.txt", 100);
        dir.file("desktop.ini", 1);
        let status = std::process::Command::new("attrib").args(["+h", "+s"]).arg(dir.0.join("desktop.ini")).status().unwrap();
        assert!(status.success());
        let files = list(dir.0.to_str().unwrap(), 10).unwrap();
        assert_eq!(names(&files), ["shown.txt"]);
    }

    #[test]
    fn a_file_path_or_quoted_path_means_its_folder() {
        let dir = TempDir::new("resolve");
        dir.file("a.txt", 1);
        let file = dir.0.join("a.txt");
        assert_eq!(resolve_folder(file.to_str().unwrap()).unwrap(), dir.0);
        assert_eq!(resolve_folder(&format!("  \"{}\" ", dir.0.display())).unwrap(), dir.0);
    }

    #[test]
    fn missing_folder_is_reported() {
        let missing = std::env::temp_dir().join("deskwidget-test-no-such-folder");
        assert_eq!(list(missing.to_str().unwrap(), 5).unwrap_err(), "폴더를 찾을 수 없어요");
    }

    #[test]
    fn empty_folder_option_means_downloads() {
        let downloads = com::run(COINIT_APARTMENTTHREADED, || resolve_folder("  ")).unwrap().unwrap();
        println!("downloads {}", downloads.display());
        assert!(downloads.is_absolute());
    }
}
