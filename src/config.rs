use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn uid() -> String {
    let mut b = [0u8; 4];
    rand::thread_rng().fill_bytes(&mut b);
    format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3])
}

pub fn gen_token() -> String {
    let mut b = [0u8; 6];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Button {
    #[serde(default = "uid")]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(rename = "type", default = "default_type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub wide: bool,
}

fn default_color() -> String {
    "#334155".to_string()
}

fn default_type() -> String {
    "hotkey".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default = "gen_token")]
    pub token: String,
    #[serde(default = "default_columns")]
    pub columns: u8,
    #[serde(default = "default_true")]
    pub show_sounds: bool,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    #[serde(default)]
    pub admin_mode: bool,
    #[serde(default = "default_buttons")]
    pub buttons: Vec<Button>,
}

fn default_columns() -> u8 {
    4
}

fn default_true() -> bool {
    true
}

fn default_buttons() -> Vec<Button> {
    vec![
        Button {
            id: uid(),
            label: "Микрофон".into(),
            icon: "mic".into(),
            color: "#5cc8ff".into(),
            kind: "hotkey".into(),
            keys: Some("ctrl+shift+f9".into()),
            sound: None,
            text: None,
            scope: None,
            wide: false,
        },
        Button {
            id: uid(),
            label: "Звук".into(),
            icon: "headphones".into(),
            color: "#a98bff".into(),
            kind: "hotkey".into(),
            keys: Some("ctrl+shift+f10".into()),
            sound: None,
            text: None,
            scope: None,
            wide: false,
        },
        Button {
            id: uid(),
            label: "Стоп".into(),
            icon: "stop".into(),
            color: "#ff6b5b".into(),
            kind: "sp_stop".into(),
            keys: None,
            sound: None,
            text: None,
            scope: None,
            wide: false,
        },
        Button {
            id: uid(),
            label: "Музыка".into(),
            icon: "play-pause".into(),
            color: "#ffb547".into(),
            kind: "hotkey".into(),
            keys: Some("media_play_pause".into()),
            sound: None,
            text: None,
            scope: None,
            wide: false,
        },
        Button {
            id: uid(),
            label: "Тише".into(),
            icon: "volume-down".into(),
            color: "#f2f2ee".into(),
            kind: "hotkey".into(),
            keys: Some("volume_down".into()),
            sound: None,
            text: None,
            scope: None,
            wide: false,
        },
        Button {
            id: uid(),
            label: "Громче".into(),
            icon: "volume-up".into(),
            color: "#f2f2ee".into(),
            kind: "hotkey".into(),
            keys: Some("volume_up".into()),
            sound: None,
            text: None,
            scope: None,
            wide: false,
        },
    ]
}

#[derive(Debug, Deserialize)]
struct RawConfig {
    token: Option<String>,
    columns: Option<u8>,
    #[serde(rename = "showSounds")]
    show_sounds: Option<bool>,
    #[serde(rename = "autoUpdate")]
    auto_update: Option<bool>,
    #[serde(rename = "adminMode")]
    admin_mode: Option<bool>,
    buttons: Option<Vec<Button>>,
}

pub fn load_config(dir: &Path) -> Config {
    let path = dir.join("config.json");
    let raw: Option<RawConfig> = if path.exists() {
        match fs::read_to_string(&path) {
            Ok(s) => match serde_json::from_str::<RawConfig>(&s) {
                Ok(r) => Some(r),
                Err(_) => {
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let bad = dir.join(format!("config.bad-{ts}.json"));
                    let _ = fs::rename(&path, &bad);
                    None
                }
            },
            Err(_) => None,
        }
    } else {
        None
    };

    let cfg = match raw {
        Some(r) => Config {
            token: r
                .token
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(gen_token),
            columns: r.columns.filter(|c| matches!(c, 3 | 4 | 5)).unwrap_or(4),
            show_sounds: r.show_sounds.unwrap_or(true),
            auto_update: r.auto_update.unwrap_or(true),
            admin_mode: r.admin_mode.unwrap_or(false),
            buttons: r.buttons.unwrap_or_else(default_buttons),
        },
        None => Config {
            token: gen_token(),
            columns: 4,
            show_sounds: true,
            auto_update: true,
            admin_mode: false,
            buttons: default_buttons(),
        },
    };
    let _ = save_config(dir, &cfg);
    cfg
}

pub fn save_config(dir: &Path, cfg: &Config) -> std::io::Result<()> {
    let path = dir.join("config.json");
    let tmp = dir.join("config.json.tmp");
    let data = serde_json::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn vk_map() -> &'static HashMap<&'static str, u8> {
    static MAP: OnceLock<HashMap<&'static str, u8>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::from([
            ("ctrl", 0x11u8),
            ("shift", 0x10),
            ("alt", 0x12),
            ("win", 0x5b),
            ("space", 0x20),
            ("enter", 0x0d),
            ("tab", 0x09),
            ("esc", 0x1b),
            ("backspace", 0x08),
            ("insert", 0x2d),
            ("delete", 0x2e),
            ("home", 0x24),
            ("end", 0x23),
            ("pageup", 0x21),
            ("pagedown", 0x22),
            ("up", 0x26),
            ("down", 0x28),
            ("left", 0x25),
            ("right", 0x27),
            ("numpad_mul", 0x6a),
            ("numpad_add", 0x6b),
            ("numpad_sub", 0x6d),
            ("numpad_dot", 0x6e),
            ("numpad_div", 0x6f),
            ("volume_mute", 0xad),
            ("volume_down", 0xae),
            ("volume_up", 0xaf),
            ("media_next", 0xb0),
            ("media_prev", 0xb1),
            ("media_stop", 0xb2),
            ("media_play_pause", 0xb3),
            (";", 0xba),
            ("=", 0xbb),
            (",", 0xbc),
            ("-", 0xbd),
            (".", 0xbe),
            ("/", 0xbf),
            ("`", 0xc0),
            ("[", 0xdb),
            ("\\", 0xdc),
            ("]", 0xdd),
            ("'", 0xde),
        ]);
        for i in 1..=24u8 {
            let key: &'static str = Box::leak(format!("f{i}").into_boxed_str());
            m.insert(key, 0x6f + i);
        }
        for c in b'a'..=b'z' {
            let key: &'static str =
                Box::leak(String::from(c as char).into_boxed_str());
            m.insert(key, c - 32);
        }
        for d in 0..=9u8 {
            let k1: &'static str = Box::leak(format!("{d}").into_boxed_str());
            let k2: &'static str = Box::leak(format!("numpad{d}").into_boxed_str());
            m.insert(k1, 0x30 + d);
            m.insert(k2, 0x60 + d);
        }
        m
    })
}

pub fn combo_to_vks(combo: &str) -> Result<Vec<u8>, String> {
    if combo.trim().is_empty() {
        return Err("Не задана комбинация клавиш".into());
    }
    let map = vk_map();
    let mut out = Vec::new();
    for part in combo.split('+') {
        let k = part.trim();
        let vk = map
            .get(k)
            .copied()
            .ok_or_else(|| format!("Неизвестная клавиша: {k}"))?;
        out.push(vk);
    }
    Ok(out)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 20
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn valid_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

pub fn clean_button(b: &Button) -> Result<Button, String> {
    let id = if valid_id(&b.id) {
        b.id.clone()
    } else {
        uid()
    };
    let label: String = b.label.chars().take(30).collect();
    let icon: String = b.icon.chars().take(24).collect();
    let color = if valid_color(&b.color) {
        b.color.clone()
    } else {
        "#334155".to_string()
    };
    let kind = match b.kind.as_str() {
        "hotkey" | "sound" | "sp_stop" | "sp_pause" | "mic_mute" | "chat" => b.kind.clone(),
        _ => "hotkey".to_string(),
    };
    let mut out = Button {
        id,
        label,
        icon,
        color,
        kind: kind.clone(),
        keys: None,
        sound: None,
        text: None,
        scope: None,
        wide: b.wide && kind != "chat",
    };
    match kind.as_str() {
        "hotkey" => {
            let keys: String = b
                .keys
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .chars()
                .take(60)
                .collect();
            if !keys.is_empty() {
                combo_to_vks(&keys)?;
            }
            out.keys = Some(keys);
        }
        "sound" => {
            out.sound = Some(b.sound.as_deref().unwrap_or("").chars().take(200).collect());
        }
        "chat" => {
            out.text = Some(
                b.text
                    .as_deref()
                    .unwrap_or("")
                    .replace('\r', "")
                    .chars()
                    .take(250)
                    .collect(),
            );
            out.scope = Some(if b.scope.as_deref() == Some("team") {
                "team".into()
            } else {
                "all".into()
            });
        }
        _ => {}
    }
    Ok(out)
}

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}
