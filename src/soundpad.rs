use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::Mutex;
use tokio::time::{sleep, timeout, Instant};

const PIPE_NAME: &str = r"\\.\pipe\sp_remote_control";

#[derive(Debug, Clone, Serialize)]
pub struct SoundItem {
    pub index: u32,
    pub title: String,
    pub duration: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Clone)]
pub struct SoundpadClient {
    queue: Arc<Mutex<()>>,
    last_played: Arc<Mutex<(u32, String)>>,
}

impl SoundpadClient {
    pub fn new() -> Self {
        Self {
            queue: Arc::new(Mutex::new(())),
            last_played: Arc::new(Mutex::new((0, String::new()))),
        }
    }

    async fn raw(&self, cmd: &str, timeout_ms: u64) -> Result<String, String> {
        let is_xml = cmd.starts_with("GetSoundlist") || cmd.starts_with("GetCategories");
        let connect_deadline = Instant::now() + Duration::from_millis(400);
        let mut client = loop {
            match ClientOptions::new().open(PIPE_NAME) {
                Ok(c) => break c,
                Err(_) if Instant::now() < connect_deadline => {
                    sleep(Duration::from_millis(20)).await;
                }
                Err(_) => return Err("Soundpad не запущен".into()),
            }
        };

        let fut = async {
            client
                .write_all(cmd.as_bytes())
                .await
                .map_err(|_| "Soundpad не запущен".to_string())?;
            let _ = client.flush().await;

            let mut buf = Vec::with_capacity(if is_xml { 16384 } else { 128 });
            let mut tmp = [0u8; 4096];
            loop {
                match client.read(&mut tmp).await {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        let s = String::from_utf8_lossy(&buf);
                        let tail = s.trim_end();
                        if !is_xml
                            || tail.ends_with("</Soundlist>")
                            || tail.ends_with("</Categories>")
                            || (tail.ends_with("/>")
                                && (tail.contains("<Soundlist") || tail.contains("<Categories")))
                        {
                            break;
                        }
                    }
                    Err(_) => {
                        if buf.is_empty() {
                            return Err("Soundpad не запущен".to_string());
                        }
                        break;
                    }
                }
            }
            Ok::<String, String>(String::from_utf8_lossy(&buf).into_owned())
        };

        match timeout(Duration::from_millis(timeout_ms), fut).await {
            Ok(r) => r,
            Err(_) => Err("Soundpad не ответил".into()),
        }
    }

    pub async fn cmd(&self, command: &str, timeout_ms: u64) -> Result<String, String> {
        let _guard = self.queue.lock().await;
        self.raw(command, timeout_ms).await
    }

    pub async fn get_sounds(&self) -> Result<Vec<SoundItem>, String> {
        let xml = self.cmd("GetSoundlist()", 2500).await?;
        let mut sounds = parse_soundlist(&xml);
        if !sounds.is_empty() {
            if let Ok(cats_xml) = self.cmd("GetCategories(true, false)", 2000).await {
                let cats = parse_categories(&cats_xml);
                for s in &mut sounds {
                    if let Some(cat) = cats.get(&s.index) {
                        s.category = Some(cat.clone());
                    }
                }
            }
        }
        Ok(sounds)
    }

    pub async fn play_sound(&self, index: u32, title: Option<String>) -> Result<(), String> {
        let r = self.cmd(&format!("DoPlaySound({index})"), 2000).await?;
        if !r.starts_with("R-200") {
            return Err("Soundpad не смог включить звук".into());
        }
        let resolved_title = match title {
            Some(t) if !t.is_empty() => t,
            _ => self
                .get_sounds()
                .await
                .ok()
                .and_then(|v| v.into_iter().find(|s| s.index == index).map(|s| s.title))
                .unwrap_or_default(),
        };
        *self.last_played.lock().await = (index, resolved_title);
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        self.cmd("DoStopSound()", 2000).await?;
        *self.last_played.lock().await = (0, String::new());
        Ok(())
    }

    pub async fn toggle_pause(&self) -> Result<(), String> {
        self.cmd("DoTogglePause()", 2000).await?;
        Ok(())
    }

    pub async fn next(&self) -> Result<(), String> {
        self.cmd("DoPlayNextSound()", 2000).await?;
        *self.last_played.lock().await = (0, String::new());
        Ok(())
    }

    pub async fn prev(&self) -> Result<(), String> {
        self.cmd("DoPlayPreviousSound()", 2000).await?;
        *self.last_played.lock().await = (0, String::new());
        Ok(())
    }

    pub async fn random(&self) -> Result<(), String> {
        self.cmd("DoPlayRandomSound(true, true)", 2000).await?;
        *self.last_played.lock().await = (0, String::new());
        Ok(())
    }

    pub async fn seek_ms(&self, ms: u64) -> Result<(), String> {
        let res = self.raw(&format!("DoSeekMs({})", ms), 2000).await?;
        if !res.starts_with("R-200") {
            return Err(format!("Soundpad: {}", res));
        }
        Ok(())
    }

    pub async fn get_volume(&self) -> Option<u8> {
        let res = self.raw("GetVolume()", 1000).await.ok()?;
        let val: f32 = res.trim().parse().ok()?;
        Some(val.round().clamp(0.0, 100.0) as u8)
    }

    pub async fn set_volume(&self, vol: u8) -> Result<(), String> {
        let v = vol.min(100);
        let res = self.raw(&format!("SetVolume({})", v), 1500).await?;
        if !res.starts_with("R-200") {
            return Err(format!("Soundpad: {}", res));
        }
        Ok(())
    }

    pub async fn last_title(&self) -> String {
        self.last_played.lock().await.1.clone()
    }
}

fn decode_xml(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn parse_attr(tag: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(decode_xml(&tag[start..end]))
}

fn parse_soundlist(xml: &str) -> Vec<SoundItem> {
    let mut sounds = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<Sound ") {
        let after = &rest[pos + 7..];
        let Some(end) = after.find('>') else { break };
        let attrs = &after[..end];
        rest = &after[end + 1..];

        let index = parse_attr(attrs, "index")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if index == 0 {
            continue;
        }
        let title_attr = parse_attr(attrs, "title").unwrap_or_default();
        let url_attr = parse_attr(attrs, "url").unwrap_or_default();
        let duration = parse_attr(attrs, "duration").unwrap_or_default();
        let title = if !title_attr.is_empty() {
            title_attr
        } else {
            Path::new(&url_attr)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("Звук {index}"))
        };
        sounds.push(SoundItem {
            index,
            title,
            duration,
            category: None,
        });
    }
    sounds
}

fn parse_categories(xml: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<Category ") {
        let after = &rest[pos + 10..];
        let Some(end) = after.find('>') else { break };
        let attrs = &after[..end];
        let self_closing = attrs.ends_with('/');
        rest = &after[end + 1..];

        let hidden = parse_attr(attrs, "hidden").as_deref() == Some("true");
        let cat_type = parse_attr(attrs, "type").unwrap_or_default();
        let name = parse_attr(attrs, "name").unwrap_or_default();
        if self_closing {
            continue;
        }
        let Some(close_pos) = rest.find("</Category>") else {
            break;
        };
        let body = &rest[..close_pos];
        rest = &rest[close_pos + 11..];

        if hidden || cat_type == "1" || name.trim().is_empty() {
            continue;
        }
        let mut inner = body;
        while let Some(spos) = inner.find("<Sound ") {
            let safter = &inner[spos + 7..];
            let Some(send) = safter.find('>') else { break };
            let sattrs = &safter[..send];
            inner = &safter[send + 1..];
            if let Some(idx) = parse_attr(sattrs, "index").and_then(|s| s.parse::<u32>().ok()) {
                if idx > 0 {
                    map.entry(idx).or_insert_with(|| name.clone());
                }
            }
        }
    }
    map
}
