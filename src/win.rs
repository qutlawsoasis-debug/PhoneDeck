use crate::config::combo_to_vks;
use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::Duration;
use windows::core::{GUID, PCWSTR};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const CF_UNICODETEXT: u32 = 13;

#[derive(Debug, Clone)]
pub enum WinError {
    Uipi(String),
    AntiCheat(String),
    NotGame,
    Message(String),
}

impl WinError {
    pub fn into_status_and_msg(self) -> (u16, String) {
        match self {
            WinError::Uipi(name) => (
                500,
                format!(
                    "{} запущена от администратора, и Windows не пропускает нажатия. Включи «Поверх игр от администратора» в настройках PhoneDeck на вкладке «Подключение»",
                    if name == "game" { "Игра" } else { &name }
                ),
            ),
            WinError::AntiCheat(name) => (
                500,
                format!(
                    "Античит {name} блокирует эмуляцию клавиш, пока запущена игра — громкость, музыка и Soundpad работают, а горячие клавиши и чат CS2 античит не пропускает"
                ),
            ),
            WinError::NotGame => (
                500,
                "Сообщение отправляется, только когда на экране CS2. Переключись в игру и нажми ещё раз".into(),
            ),
            WinError::Message(m) => (500, m),
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn set_dark_titlebar(hwnd: isize) {
    unsafe {
        let val: i32 = 1;
        let _ = DwmSetWindowAttribute(
            HWND(hwnd as *mut _),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &val as *const _ as *const _,
            size_of::<i32>() as u32,
        );
    }
}

pub fn open_external(url: &str) {
    let verb = to_wide("open");
    let file = to_wide(url);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn is_self_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

fn process_elevated(pid: u32) -> i32 {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return -1;
        };
        let mut token = HANDLE::default();
        let res = if OpenProcessToken(h, TOKEN_QUERY, &mut token).is_ok() {
            let mut elev = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elev as *mut _ as *mut _),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            if ok {
                if elev.TokenIsElevated != 0 { 1 } else { 0 }
            } else {
                -1
            }
        } else {
            -1
        };
        let _ = CloseHandle(h);
        res
    }
}

fn process_name_by_pid(target_pid: u32) -> Option<String> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID == target_pid {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let s = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    found = Some(s.trim_end_matches(".exe").to_string());
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn is_process_running(exe_lower: &str) -> bool {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut hit = false;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let s = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                if s == exe_lower {
                    hit = true;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        hit
    }
}

fn is_service_running(name: &str) -> bool {
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return false;
        };
        let w = to_wide(name);
        let running = if let Ok(svc) = OpenServiceW(scm, PCWSTR(w.as_ptr()), SERVICE_QUERY_STATUS) {
            let mut st = SERVICE_STATUS::default();
            let ok = QueryServiceStatus(svc, &mut st).is_ok() && st.dwCurrentState == SERVICE_RUNNING;
            let _ = CloseServiceHandle(svc);
            ok
        } else {
            false
        };
        let _ = CloseServiceHandle(scm);
        running
    }
}

pub fn is_faceit_active() -> bool {
    is_service_running("FACEIT") && is_process_running("cs2.exe")
}

fn foreground_pid() -> u32 {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid
    }
}

fn blocked_foreground(self_elevated: bool) -> Option<String> {
    if self_elevated {
        return None;
    }
    let pid = foreground_pid();
    if pid == 0 {
        return None;
    }
    if process_elevated(pid) == 0 {
        return None;
    }
    Some(process_name_by_pid(pid).unwrap_or_else(|| "game".into()))
}

fn foreground_name() -> String {
    let pid = foreground_pid();
    if pid == 0 {
        return String::new();
    }
    process_name_by_pid(pid).unwrap_or_default()
}

fn is_extended(vk: u8) -> bool {
    (0xA6..=0xB7).contains(&vk)
        || (0x21..=0x2E).contains(&vk)
        || matches!(vk, 0x6F | 0xA3 | 0xA5 | 0x5B | 0x5C)
}

fn make_input(vk: u8, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk as u16),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    unsafe {
        let _ = SendInput(inputs, size_of::<INPUT>() as i32);
    }
}

fn release_mods() {
    const MODS: [u8; 8] = [0xA2, 0xA3, 0xA0, 0xA1, 0xA4, 0xA5, 0x5B, 0x5C];
    let mut ups = Vec::new();
    for vk in MODS {
        let down = unsafe { GetAsyncKeyState(vk as i32) } < 0;
        if down {
            ups.push(make_input(vk, true));
        }
    }
    if !ups.is_empty() {
        send_inputs(&ups);
        thread::sleep(Duration::from_millis(15));
    }
}

fn press_vks(vks: &[u8]) {
    let downs: Vec<INPUT> = vks.iter().map(|&v| make_input(v, false)).collect();
    send_inputs(&downs);
    thread::sleep(Duration::from_millis(55));
    let ups: Vec<INPUT> = vks.iter().rev().map(|&v| make_input(v, true)).collect();
    send_inputs(&ups);
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MediaState {
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AudioState {
    pub volume: u8,
    pub muted: bool,
    #[serde(rename = "micMuted", skip_serializing_if = "Option::is_none")]
    pub mic_muted: Option<bool>,
    pub media: MediaState,
}

fn default_endpoint(flow: windows::Win32::Media::Audio::EDataFlow) -> Option<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

fn volume_action(vk: u8) -> bool {
    let Some(ep) = default_endpoint(eRender) else {
        return false;
    };
    let ctx: *const GUID = &GUID::zeroed();
    unsafe {
        match vk {
            0xAF => ep.VolumeStepUp(ctx).is_ok(),
            0xAE => ep.VolumeStepDown(ctx).is_ok(),
            0xAD => match ep.GetMute() {
                Ok(m) => ep.SetMute(!m.as_bool(), ctx).is_ok(),
                Err(_) => false,
            },
            _ => false,
        }
    }
}

fn read_volume() -> (u8, bool) {
    let Some(ep) = default_endpoint(eRender) else {
        return (50, false);
    };
    unsafe {
        let scalar = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5);
        let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        ((scalar * 100.0).round().clamp(0.0, 100.0) as u8, muted)
    }
}

fn read_mic_muted() -> Option<bool> {
    let ep = default_endpoint(eCapture)?;
    unsafe { ep.GetMute().ok().map(|b| b.as_bool()) }
}

fn write_volume(volume: Option<u8>, muted: Option<bool>, mic_muted: Option<bool>) -> (u8, bool, Option<bool>) {
    if volume.is_some() || muted.is_some() {
        if let Some(ep) = default_endpoint(eRender) {
            let ctx: *const GUID = &GUID::zeroed();
            unsafe {
                if let Some(v) = volume {
                    let s = (v.min(100) as f32) / 100.0;
                    let _ = ep.SetMasterVolumeLevelScalar(s, ctx);
                }
                if let Some(m) = muted {
                    let _ = ep.SetMute(m, ctx);
                }
            }
        }
    }
    if let Some(mm) = mic_muted {
        if let Some(ep) = default_endpoint(eCapture) {
            let ctx: *const GUID = &GUID::zeroed();
            unsafe {
                let _ = ep.SetMute(mm, ctx);
            }
        }
    }
    let (v, m) = read_volume();
    (v, m, read_mic_muted())
}

fn read_media(mgr: &Option<GlobalSystemMediaTransportControlsSessionManager>) -> MediaState {
    let mut out = MediaState {
        active: false,
        playing: false,
        title: String::new(),
        artist: String::new(),
    };
    let Some(mgr) = mgr else {
        return out;
    };
    let session = mgr.GetCurrentSession().ok().or_else(|| {
        mgr.GetSessions()
            .ok()
            .and_then(|list| list.GetAt(0).ok())
    });
    let Some(s) = session else {
        return out;
    };
    if let Ok(info) = s.GetPlaybackInfo() {
        if let Ok(st) = info.PlaybackStatus() {
            out.playing = st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
        }
    }
    if let Ok(op) = s.TryGetMediaPropertiesAsync() {
        if let Ok(props) = op.get() {
            out.title = props.Title().map(|h| h.to_string()).unwrap_or_default();
            out.artist = props.Artist().map(|h| h.to_string()).unwrap_or_default();
        }
    }
    out.active = !out.title.is_empty() || out.playing;
    out
}

fn media_action(mgr: &Option<GlobalSystemMediaTransportControlsSessionManager>, vk: u8) -> bool {
    let Some(mgr) = mgr else {
        return false;
    };
    let session = mgr.GetCurrentSession().ok().or_else(|| {
        mgr.GetSessions()
            .ok()
            .and_then(|list| list.GetAt(0).ok())
    });
    let Some(s) = session else {
        return false;
    };
    let op = match vk {
        0xB3 => s.TryTogglePlayPauseAsync(),
        0xB0 => s.TrySkipNextAsync(),
        0xB1 => s.TrySkipPreviousAsync(),
        0xB2 => s.TryStopAsync(),
        _ => return false,
    };
    op.and_then(|a| a.get()).unwrap_or(false)
}

fn get_clipboard_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let mut out = None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
            let ptr = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)));
                let _ = GlobalUnlock(HGLOBAL(h.0));
            }
        }
        let _ = CloseClipboard();
        out
    }
}

fn set_clipboard_text(text: &str) -> Result<(), String> {
    let wide = to_wide(text);
    let bytes = wide.len() * 2;
    for _ in 0..8 {
        unsafe {
            if OpenClipboard(HWND::default()).is_ok() {
                let _ = EmptyClipboard();
                if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
                    let dst = GlobalLock(hmem) as *mut u16;
                    if !dst.is_null() {
                        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                        let _ = GlobalUnlock(hmem);
                        let res = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0));
                        let _ = CloseClipboard();
                        if res.is_ok() {
                            return Ok(());
                        }
                    } else {
                        let _ = GlobalFree(hmem);
                        let _ = CloseClipboard();
                    }
                } else {
                    let _ = CloseClipboard();
                }
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    Err("Не удалось записать текст в буфер обмена".into())
}

fn send_chat_sync(key_vk: u8, text: &str, self_elevated: bool) -> Result<(), WinError> {
    let fg_name = foreground_name().to_lowercase();
    if fg_name != "cs2" && fg_name != "csgo" {
        return Err(WinError::NotGame);
    }
    if let Some(b) = blocked_foreground(self_elevated) {
        return Err(WinError::Uipi(b));
    }
    if is_faceit_active() {
        return Err(WinError::AntiCheat("FACEIT".into()));
    }
    let old = get_clipboard_text();
    set_clipboard_text(text).map_err(WinError::Message)?;
    release_mods();
    press_vks(&[key_vk]);
    thread::sleep(Duration::from_millis(250));
    release_mods();
    press_vks(&[0x11, 0x56]);
    thread::sleep(Duration::from_millis(180));
    press_vks(&[0x0D]);
    thread::sleep(Duration::from_millis(250));
    if let Some(prev) = old {
        let _ = set_clipboard_text(&prev);
    }
    Ok(())
}

enum WinMsg {
    Combo {
        vks: Vec<u8>,
        tx: mpsc::Sender<Result<(), WinError>>,
    },
    Chat {
        key: u8,
        text: String,
        tx: mpsc::Sender<Result<(), WinError>>,
    },
    GetAudio {
        tx: mpsc::Sender<AudioState>,
    },
    SetAudio {
        volume: Option<u8>,
        muted: Option<bool>,
        mic_muted: Option<bool>,
        tx: mpsc::Sender<AudioState>,
    },
    Media {
        vk: u8,
        tx: mpsc::Sender<AudioState>,
    },
}

fn ensure_media_mgr(
    mgr: &mut Option<GlobalSystemMediaTransportControlsSessionManager>,
    tried: &mut bool,
) {
    if !*tried {
        *tried = true;
        *mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .ok()
            .and_then(|op| op.get().ok());
    }
}

fn worker_tx() -> &'static mpsc::Sender<WinMsg> {
    static TX: OnceLock<mpsc::Sender<WinMsg>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<WinMsg>();
        thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let self_elevated = is_self_elevated();
            let mut media_mgr: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
            let mut media_tried = false;

            while let Ok(msg) = rx.recv() {
                match msg {
                    WinMsg::Combo { vks, tx } => {
                        let res = if vks.len() == 1
                            && matches!(vks[0], 0xAD | 0xAE | 0xAF)
                            && volume_action(vks[0])
                        {
                            Ok(())
                        } else if vks.len() == 1 && matches!(vks[0], 0xB0 | 0xB1 | 0xB2 | 0xB3) {
                            ensure_media_mgr(&mut media_mgr, &mut media_tried);
                            if media_action(&media_mgr, vks[0]) {
                                Ok(())
                            } else if let Some(b) = blocked_foreground(self_elevated) {
                                Err(WinError::Uipi(b))
                            } else if is_faceit_active() {
                                press_vks(&vks);
                                Err(WinError::AntiCheat("FACEIT".into()))
                            } else {
                                press_vks(&vks);
                                Ok(())
                            }
                        } else if let Some(b) = blocked_foreground(self_elevated) {
                            Err(WinError::Uipi(b))
                        } else if is_faceit_active() {
                            press_vks(&vks);
                            Err(WinError::AntiCheat("FACEIT".into()))
                        } else {
                            press_vks(&vks);
                            Ok(())
                        };
                        let _ = tx.send(res);
                    }
                    WinMsg::Chat { key, text, tx } => {
                        let _ = tx.send(send_chat_sync(key, &text, self_elevated));
                    }
                    WinMsg::GetAudio { tx } => {
                        ensure_media_mgr(&mut media_mgr, &mut media_tried);
                        let (volume, muted) = read_volume();
                        let mic_muted = read_mic_muted();
                        let media = read_media(&media_mgr);
                        let _ = tx.send(AudioState {
                            volume,
                            muted,
                            mic_muted,
                            media,
                        });
                    }
                    WinMsg::SetAudio {
                        volume,
                        muted,
                        mic_muted,
                        tx,
                    } => {
                        ensure_media_mgr(&mut media_mgr, &mut media_tried);
                        let (v, m, mm) = write_volume(volume, muted, mic_muted);
                        let media = read_media(&media_mgr);
                        let _ = tx.send(AudioState {
                            volume: v,
                            muted: m,
                            mic_muted: mm,
                            media,
                        });
                    }
                    WinMsg::Media { vk, tx } => {
                        ensure_media_mgr(&mut media_mgr, &mut media_tried);
                        if !media_action(&media_mgr, vk) && !is_faceit_active() {
                            press_vks(&[vk]);
                        }
                        thread::sleep(Duration::from_millis(80));
                        let (volume, muted) = read_volume();
                        let mic_muted = read_mic_muted();
                        let media = read_media(&media_mgr);
                        let _ = tx.send(AudioState {
                            volume,
                            muted,
                            mic_muted,
                            media,
                        });
                    }
                }
            }
        });
        tx
    })
}

pub async fn get_audio_state() -> AudioState {
    let (tx, rx) = mpsc::channel();
    if worker_tx().send(WinMsg::GetAudio { tx }).is_ok() {
        if let Ok(Ok(st)) = tokio::task::spawn_blocking(move || rx.recv()).await {
            return st;
        }
    }
    AudioState {
        volume: 50,
        muted: false,
        mic_muted: None,
        media: MediaState {
            active: false,
            playing: false,
            title: String::new(),
            artist: String::new(),
        },
    }
}

pub async fn set_audio_state(
    volume: Option<u8>,
    muted: Option<bool>,
    mic_muted: Option<bool>,
) -> AudioState {
    let (tx, rx) = mpsc::channel();
    if worker_tx()
        .send(WinMsg::SetAudio {
            volume,
            muted,
            mic_muted,
            tx,
        })
        .is_ok()
    {
        if let Ok(Ok(st)) = tokio::task::spawn_blocking(move || rx.recv()).await {
            return st;
        }
    }
    get_audio_state().await
}

pub async fn toggle_mic_mute() -> Result<AudioState, String> {
    let cur = get_audio_state().await;
    let Some(was) = cur.mic_muted else {
        return Err("Микрофон Windows по умолчанию не найден".into());
    };
    Ok(set_audio_state(None, None, Some(!was)).await)
}

pub async fn trigger_media_action(action: &str) -> AudioState {
    let vk = match action {
        "next" => 0xB0,
        "prev" => 0xB1,
        "stop" => 0xB2,
        _ => 0xB3,
    };
    let (tx, rx) = mpsc::channel();
    if worker_tx().send(WinMsg::Media { vk, tx }).is_ok() {
        if let Ok(Ok(st)) = tokio::task::spawn_blocking(move || rx.recv()).await {
            return st;
        }
    }
    get_audio_state().await
}

pub async fn press_combo(combo: &str) -> Result<(), WinError> {
    let vks = combo_to_vks(combo).map_err(WinError::Message)?;
    let (tx, rx) = mpsc::channel();
    worker_tx()
        .send(WinMsg::Combo { vks, tx })
        .map_err(|_| WinError::Message("Модуль клавиш недоступен".into()))?;
    tokio::task::spawn_blocking(move || rx.recv().unwrap_or(Ok(())))
        .await
        .map_err(|_| WinError::Message("Ошибка ожидания клавиши".into()))?
}

pub async fn send_chat(text: &str, scope: &str) -> Result<(), WinError> {
    if text.trim().is_empty() {
        return Err(WinError::Message("У кнопки не задан текст сообщения".into()));
    }
    let formatted = text.replace('\n', "\u{2028}");
    let key = if scope == "team" { 0x55 } else { 0x59 };
    let (tx, rx) = mpsc::channel();
    worker_tx()
        .send(WinMsg::Chat {
            key,
            text: formatted,
            tx,
        })
        .map_err(|_| WinError::Message("Модуль клавиш недоступен".into()))?;
    tokio::task::spawn_blocking(move || rx.recv().unwrap_or(Ok(())))
        .await
        .map_err(|_| WinError::Message("Ошибка отправки чата".into()))?
}

// ---------- Windows system integration (firewall, autostart, admin task) ----------

fn ps_quiet(script: &str) -> String {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FirewallStatus {
    pub blocked: bool,
    pub allowed: bool,
    pub ok: bool,
}

pub fn firewall_status(port: u16) -> FirewallStatus {
    let out = ps_quiet(&format!(
        "$b = @(Get-NetFirewallRule -DisplayName 'Node.js JavaScript Runtime' -ErrorAction SilentlyContinue | Where-Object {{ $_.Action -eq 'Block' -and $_.Enabled -eq 'True' }}).Count; \
         $a = @(Get-NetFirewallRule -DisplayName 'PhoneDeck {port}' -ErrorAction SilentlyContinue | Where-Object {{ $_.Enabled -eq 'True' -and $_.Action -eq 'Allow' }}).Count; \
         \"$b,$a\""
    ));
    let mut parts = out.split(',');
    let blocked = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0) > 0;
    let allowed = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0) > 0;
    FirewallStatus {
        blocked,
        allowed,
        ok: !blocked && allowed,
    }
}

pub fn fix_firewall(port: u16) {
    let cmd = format!(
        "netsh advfirewall firewall delete rule name=\"PhoneDeck {port}\" >nul 2>&1 & \
         netsh advfirewall firewall add rule name=\"PhoneDeck {port}\" dir=in action=allow protocol=TCP localport={port} remoteip=LocalSubnet profile=any >nul"
    );
    let inner = format!(
        "Get-NetFirewallRule -DisplayName 'Node.js JavaScript Runtime' -ErrorAction SilentlyContinue | Where-Object Action -eq Block | Remove-NetFirewallRule; \
         Get-NetFirewallRule -DisplayName 'PhoneDeck {port}' -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
         New-NetFirewallRule -DisplayName 'PhoneDeck {port}' -Direction Inbound -Protocol TCP -LocalPort {port} -RemoteAddress LocalSubnet -Action Allow -Profile Any | Out-Null"
    );
    let encoded = utf16_base64(&inner);
    let _ = cmd;
    let _ = ps_quiet(&format!(
        "Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile','-EncodedCommand','{encoded}'"
    ));
}

pub fn startup_lnk_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| {
        PathBuf::from(a)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join("PhoneDeck.lnk")
    })
}

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "PhoneDeck";

pub fn autostart_enabled() -> bool {
    if startup_lnk_path().map(|p| p.exists()).unwrap_or(false) {
        return true;
    }
    unsafe {
        let sub = to_wide(RUN_SUBKEY);
        let val = to_wide(RUN_VALUE);
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, PCWSTR(val.as_ptr()), None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart(on: bool) -> bool {
    if !on {
        if let Some(p) = startup_lnk_path() {
            let _ = std::fs::remove_file(p);
        }
        unsafe {
            let sub = to_wide(RUN_SUBKEY);
            let val = to_wide(RUN_VALUE);
            let mut hkey = windows::Win32::System::Registry::HKEY::default();
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_WRITE, &mut hkey)
                .is_ok()
            {
                let _ = RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
                let _ = RegCloseKey(hkey);
            }
        }
        return false;
    }
    if let Some(p) = startup_lnk_path() {
        let _ = std::fs::remove_file(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        let cmd = format!("\"{}\" --background", exe.display());
        let wide_cmd = to_wide(&cmd);
        unsafe {
            let sub = to_wide(RUN_SUBKEY);
            let val = to_wide(RUN_VALUE);
            let mut hkey = windows::Win32::System::Registry::HKEY::default();
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_WRITE, &mut hkey)
                .is_ok()
            {
                let bytes = std::slice::from_raw_parts(
                    wide_cmd.as_ptr() as *const u8,
                    wide_cmd.len() * 2,
                );
                let _ = RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes));
                let _ = RegCloseKey(hkey);
            }
        }
    }
    autostart_enabled()
}

pub fn admin_task_exists() -> bool {
    ps_quiet("if (Get-ScheduledTask -TaskName 'PhoneDeck' -ErrorAction SilentlyContinue) { 'yes' }")
        == "yes"
}

pub fn start_admin_task() -> bool {
    Command::new("schtasks.exe")
        .args(["/Run", "/TN", "PhoneDeck"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn build_admin_task_ps(exe: &Path, dir: &Path) -> String {
    let exe_q = exe.to_string_lossy().replace('\'', "''");
    let dir_q = dir.to_string_lossy().replace('\'', "''");
    format!(
        "$a = New-ScheduledTaskAction -Execute '{exe_q}' -Argument '--background' -WorkingDirectory '{dir_q}'\n\
         $p = New-ScheduledTaskPrincipal -UserId (\"$env:USERDOMAIN\\$env:USERNAME\") -LogonType Interactive -RunLevel Highest\n\
         $s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew\n\
         Register-ScheduledTask -TaskName 'PhoneDeck' -Description 'PhoneDeck с правами администратора: нажатия доходят до игр, запущенных от администратора' -Action $a -Principal $p -Settings $s -Force | Out-Null"
    )
}

pub fn migrate_admin_task_if_needed(exe: &Path, dir: &Path) {
    if !is_self_elevated() {
        return;
    }
    let exec = ps_quiet("(Get-ScheduledTask -TaskName 'PhoneDeck' -ErrorAction SilentlyContinue).Actions[0].Execute");
    if exec.is_empty() {
        return;
    }
    let exe_str = exe.to_string_lossy();
    let lower = exec.to_ascii_lowercase();
    if lower.contains("powershell") || !exec.eq_ignore_ascii_case(&exe_str) {
        let _ = ps_quiet(&build_admin_task_ps(exe, dir));
        let ps1 = dir.join("PhoneDeck.ps1");
        if ps1.exists() {
            let _ = std::fs::remove_file(ps1);
        }
    }
}

pub fn enable_admin_task(exe: &Path, dir: &Path) -> Result<(), String> {
    let script = build_admin_task_ps(exe, dir);
    if is_self_elevated() {
        let _ = ps_quiet(&script);
    } else {
        let enc = utf16_base64(&script);
        let _ = ps_quiet(&format!(
            "Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile','-EncodedCommand','{enc}'"
        ));
    }
    if !admin_task_exists() {
        return Err("Windows не дал прав администратора — окно подтверждения закрыли?".into());
    }
    let ps1 = dir.join("PhoneDeck.ps1");
    if ps1.exists() {
        let _ = std::fs::remove_file(ps1);
    }
    Ok(())
}

pub fn disable_admin_task() -> Result<(), String> {
    let cmd = "Unregister-ScheduledTask -TaskName 'PhoneDeck' -Confirm:$false -ErrorAction SilentlyContinue";
    if admin_task_exists() {
        if is_self_elevated() {
            let _ = ps_quiet(cmd);
        } else {
            let enc = utf16_base64(cmd);
            let _ = ps_quiet(&format!(
                "Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList '-NoProfile','-EncodedCommand','{enc}'"
            ));
        }
    }
    if admin_task_exists() {
        return Err("Не получилось удалить задачу — окно подтверждения закрыли?".into());
    }
    Ok(())
}

pub fn mark_relaunching(dir: &Path) {
    let _ = std::fs::write(dir.join(".relaunching"), std::process::id().to_string());
}

pub fn consume_relaunching(dir: &Path) -> bool {
    let p = dir.join(".relaunching");
    let Ok(meta) = std::fs::metadata(&p) else {
        return false;
    };
    let fresh = meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d < Duration::from_secs(12))
        .unwrap_or(false);
    let _ = std::fs::remove_file(&p);
    fresh
}

pub fn wait_for_pid_exit(pid: u32, max_wait: Duration) {
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let ms = max_wait.as_millis().min(u32::MAX as u128) as u32;
            let _ = WaitForSingleObject(h, ms);
            let _ = CloseHandle(h);
        }
    }
}

pub fn relaunch_after_exit(exe: &Path, dir: &Path, elevated_task: bool) {
    mark_relaunching(dir);
    if elevated_task {
        let _ = start_admin_task();
    } else {
        // Explorer launches with standard user privileges even when called from an elevated process
        let _ = Command::new("explorer.exe").arg(exe).spawn();
    }
}

pub fn utf16_base64(s: &str) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((n >> 18) & 63) as usize] as char);
        out.push(TBL[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TBL[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TBL[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn lan_ips() -> Vec<String> {
    let mut ips = Vec::new();
    if let Ok(list) = local_ip_address::list_afinet_netifas() {
        for (_name, ip) in list {
            if let std::net::IpAddr::V4(v4) = ip {
                let o = v4.octets();
                if !v4.is_loopback() && !(o[0] == 169 && o[1] == 254) {
                    let s = v4.to_string();
                    if !ips.contains(&s) {
                        ips.push(s);
                    }
                }
            }
        }
    }
    ips
}

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PhoneDeck-PC".into())
}

pub fn local_app_data_wv2() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("PhoneDeck").join("webview2")
}

pub fn cleanup_old_exe(dir: &Path) {
    let old = dir.join("PhoneDeck.exe.old");
    if old.exists() {
        let _ = std::fs::remove_file(old);
    }
}
