use crate::win::mark_relaunching;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, Mutex};

pub const REPO: &str = "qutlawsoasis-debug/PhoneDeck";
pub const VERSION: &str = match option_env!("PD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub state: String,
    pub latest: Option<String>,
    pub url: Option<String>,
    pub digest: Option<String>,
    pub page: Option<String>,
    pub notes: String,
    pub progress: u8,
    pub downloaded: u64,
    pub total: u64,
    pub just_updated: bool,
    pub checked_at: u64,
    pub error: String,
    pub current: String,
    pub is_release: bool,
    pub auto: bool,
}

impl UpdateInfo {
    pub fn new(is_release: bool, auto: bool, just_updated: bool) -> Self {
        Self {
            state: "idle".into(),
            latest: None,
            url: None,
            digest: None,
            page: None,
            notes: String::new(),
            progress: 0,
            downloaded: 0,
            total: 0,
            just_updated,
            checked_at: 0,
            error: String::new(),
            current: VERSION.to_string(),
            is_release,
            auto,
        }
    }
}

fn broadcast_upd(tx: Option<&broadcast::Sender<String>>, info: &UpdateInfo) {
    if let Some(t) = tx {
        if let Ok(j) = serde_json::to_string(&serde_json::json!({ "type": "update", "update": info })) {
            let _ = t.send(j);
        }
    }
}

pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> [u32; 3] {
        let mut out = [0u32; 3];
        for (i, part) in s.split(|c| c == '.' || c == '-').take(3).enumerate() {
            out[i] = part.parse::<u32>().unwrap_or(0);
        }
        out
    };
    let pa = parse(a);
    let pb = parse(b);
    for i in 0..3 {
        if pa[i] != pb[i] {
            return pa[i] > pb[i];
        }
    }
    false
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(serde::Deserialize)]
struct GhRelease {
    tag_name: Option<String>,
    html_url: Option<String>,
    body: Option<String>,
    assets: Option<Vec<GhAsset>>,
}

#[derive(serde::Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

pub async fn check_update(
    state: &Arc<Mutex<UpdateInfo>>,
    tx: Option<&broadcast::Sender<String>>,
) -> UpdateInfo {
    {
        let mut u = state.lock().await;
        if u.state == "downloading" || u.state == "installing" {
            return u.clone();
        }
        u.state = "checking".into();
        broadcast_upd(tx, &u);
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent("PhoneDeck-updater")
        .build();

    let res = match client {
        Ok(c) => {
            c.get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
        }
        Err(e) => Err(e),
    };

    let mut u = state.lock().await;
    match res {
        Ok(r) if r.status().is_success() => match r.json::<GhRelease>().await {
            Ok(j) => {
                let latest = j
                    .tag_name
                    .unwrap_or_default()
                    .trim_start_matches('v')
                    .to_string();
                let asset = j.assets.unwrap_or_default().into_iter().find(|a| {
                    a.name.starts_with("PhoneDeck-") && a.name.ends_with("-windows.zip")
                });
                u.latest = if latest.is_empty() {
                    None
                } else {
                    Some(latest.clone())
                };
                u.url = asset.as_ref().map(|a| a.browser_download_url.clone());
                u.digest = asset.and_then(|a| a.digest);
                u.page = j.html_url;
                u.notes = j
                    .body
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .take(1600)
                    .collect();
                u.progress = 0;
                u.downloaded = 0;
                u.total = 0;
                u.checked_at = now_ms();
                u.error.clear();
                u.state = if is_newer(&latest, VERSION) && u.url.is_some() {
                    "available".into()
                } else {
                    "uptodate".into()
                };
            }
            Err(e) => {
                u.state = "error".into();
                u.error = format!("Не получилось разобрать ответ GitHub: {e}");
                u.checked_at = now_ms();
            }
        },
        Ok(r) => {
            u.state = "error".into();
            u.error = format!("GitHub ответил {}", r.status());
            u.checked_at = now_ms();
        }
        Err(e) => {
            u.state = "error".into();
            u.error = format!("Не получилось проверить обновления: {e}");
            u.checked_at = now_ms();
        }
    }
    broadcast_upd(tx, &u);
    u.clone()
}

pub async fn install_update(
    state: &Arc<Mutex<UpdateInfo>>,
    dir: &Path,
    tx: Option<&broadcast::Sender<String>>,
) -> Result<(), String> {
    let (url, digest, is_release) = {
        let mut u = state.lock().await;
        if !u.is_release {
            return Err("Это папка разработки — обновляй через git".into());
        }
        if u.state == "downloading" || u.state == "installing" {
            return Ok(());
        }
        let Some(url) = u.url.clone() else {
            return Err("Обновление не найдено".into());
        };
        if !url.starts_with(&format!("https://github.com/{REPO}/releases/download/")) {
            return Err("Некорректный адрес обновления".into());
        }
        u.state = "downloading".into();
        u.progress = 0;
        u.downloaded = 0;
        u.total = 0;
        u.error.clear();
        broadcast_upd(tx, &u);
        (url, u.digest.clone(), u.is_release)
    };
    let _ = is_release;

    let res = do_download_and_replace(&url, digest.as_deref(), dir, state, tx).await;
    match res {
        Ok(new_exe) => {
            {
                let mut u = state.lock().await;
                u.state = "installing".into();
                u.progress = 100;
                broadcast_upd(tx, &u);
            }
            mark_relaunching(dir);
            let pid = std::process::id().to_string();
            let _ = Command::new(&new_exe)
                .args(["--background", "--updated", "--wait-pid", &pid])
                .current_dir(dir)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                std::process::exit(0);
            });
            Ok(())
        }
        Err(e) => {
            let mut u = state.lock().await;
            u.state = "error".into();
            u.error = format!("Обновление не установилось: {e}");
            broadcast_upd(tx, &u);
            Err(e)
        }
    }
}

async fn do_download_and_replace(
    url: &str,
    digest: Option<&str>,
    dir: &Path,
    state: &Arc<Mutex<UpdateInfo>>,
    tx: Option<&broadcast::Sender<String>>,
) -> Result<std::path::PathBuf, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .user_agent("PhoneDeck-updater")
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("архив не скачался: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("архив не скачался ({})", resp.status()));
    }
    let total = resp.content_length().unwrap_or(0);
    let mut bytes = Vec::with_capacity(total.min(32 * 1024 * 1024) as usize);
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    {
        let mut u = state.lock().await;
        u.total = total;
        u.downloaded = 0;
        u.progress = 0;
        broadcast_upd(tx, &u);
    }

    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("обрыв загрузки: {e}"))? {
        downloaded += chunk.len() as u64;
        bytes.extend_from_slice(&chunk);
        if last_emit.elapsed() >= Duration::from_millis(120) {
            last_emit = Instant::now();
            let pct = if total > 0 {
                ((downloaded * 100) / total).min(99) as u8
            } else {
                0
            };
            let mut u = state.lock().await;
            u.downloaded = downloaded;
            u.total = total;
            u.progress = pct;
            broadcast_upd(tx, &u);
        }
    }
    {
        let mut u = state.lock().await;
        u.downloaded = downloaded;
        u.total = total.max(downloaded);
        u.progress = 100;
        broadcast_upd(tx, &u);
    }

    if let Some(d) = digest.and_then(|s| s.strip_prefix("sha256:")) {
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if hex != d.to_lowercase() {
            return Err("контрольная сумма архива не совпала".into());
        }
    }

    let dir_owned = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let reader = std::io::Cursor::new(bytes);
        let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("битый zip: {e}"))?;
        let mut exe_bytes = Vec::new();
        let mut found = false;
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
            let name = f.name().replace('\\', "/");
            if name == "PhoneDeck/PhoneDeck.exe" || name == "PhoneDeck.exe" {
                f.read_to_end(&mut exe_bytes).map_err(|e| e.to_string())?;
                found = true;
                break;
            }
        }
        if !found || exe_bytes.is_empty() {
            return Err("в архиве не найден PhoneDeck.exe".into());
        }

        let target = dir_owned.join("PhoneDeck.exe");
        let staged = dir_owned.join("PhoneDeck.exe.new");
        let backup = dir_owned.join("PhoneDeck.exe.old");
        fs::write(&staged, &exe_bytes).map_err(|e| format!("ошибка записи: {e}"))?;
        let _ = fs::remove_file(&backup);
        if target.exists() {
            fs::rename(&target, &backup).map_err(|e| format!("не удалось заменить exe: {e}"))?;
        }
        if let Err(e) = fs::rename(&staged, &target) {
            let _ = fs::rename(&backup, &target);
            return Err(format!("не удалось установить exe: {e}"));
        }
        Ok(target)
    })
    .await
    .map_err(|e| e.to_string())?
}
