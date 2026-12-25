use crate::config::{
    clean_button, gen_token, load_config, save_config, Button, Config,
};
use crate::soundpad::{SoundItem, SoundpadClient};
use crate::updater::{check_update, install_update, UpdateInfo, VERSION};
use crate::win::{
    admin_task_exists, autostart_enabled, disable_admin_task, enable_admin_task, firewall_status,
    fix_firewall, get_audio_state, hostname, is_faceit_active, is_self_elevated, lan_ips,
    press_combo, relaunch_after_exit, send_chat, set_audio_state, set_autostart, toggle_mic_mute,
    trigger_media_action, FirewallStatus,
};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Mutex};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

const DECK_HTML: &str = include_str!("../web/deck.html");
const SETTINGS_HTML: &str = include_str!("../web/settings.html");
const ICON_SVG: &str = include_str!("../web/icon.svg");
const FONT_INTER_CYR: &[u8] = include_bytes!("../web/fonts/inter-cyrillic-opsz-normal.woff2");
const FONT_INTER_LAT: &[u8] = include_bytes!("../web/fonts/inter-latin-opsz-normal.woff2");

#[derive(Debug, Clone)]
pub enum UiCommand {
    ShowWindow,
    QuitApp,
}

pub struct AppState {
    pub dir: PathBuf,
    pub port: u16,
    pub config: Mutex<Config>,
    pub soundpad: SoundpadClient,
    pub update: Arc<Mutex<UpdateInfo>>,
    pub tx_events: broadcast::Sender<String>,
    pub sse_count: AtomicUsize,
    pub ui_tx: mpsc::UnboundedSender<UiCommand>,
    pub fw_cache: Mutex<Option<(Instant, FirewallStatus)>>,
    pub task_cache: Mutex<Option<(Instant, bool)>>,
    pub last_now: Mutex<String>,
    pub last_audio: Mutex<String>,
}

impl AppState {
    pub fn broadcast_json(&self, s: String) {
        let _ = self.tx_events.send(s);
    }
}

fn cors_headers(res: &mut Response) {
    let h = res.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, X-Token"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
}

fn json_err(status: StatusCode, msg: impl Into<String>) -> Response {
    let body = serde_json::json!({ "error": msg.into() });
    let mut r = (status, Json(body)).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    cors_headers(&mut r);
    r
}

fn json_ok<T: Serialize>(val: T) -> Response {
    let mut r = (StatusCode::OK, Json(val)).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    cors_headers(&mut r);
    r
}

fn check_local(addr: SocketAddr, headers: &HeaderMap, port: u16) -> bool {
    if !addr.ip().is_loopback() {
        return false;
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let host_ok = host == format!("localhost:{port}") || host == format!("127.0.0.1:{port}");
    if !host_ok {
        return false;
    }
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(o) => {
            o == format!("http://localhost:{port}") || o == format!("http://127.0.0.1:{port}")
        }
    }
}

fn check_authed(
    addr: SocketAddr,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    token: &str,
    port: u16,
) -> (bool, bool) {
    let is_local = check_local(addr, headers, port);
    let hdr_tok = headers
        .get("x-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let qs_tok = query.get("t").map(|s| s.as_str()).unwrap_or("");
    let token_ok = hdr_tok == token || qs_tok == token;
    (is_local, is_local || token_ok)
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(get_deck))
        .route("/index.html", get(get_deck))
        .route("/settings", get(get_settings))
        .route("/icon.svg", get(get_icon))
        .route("/manifest.json", get(get_manifest))
        .route("/fonts/:file", get(get_font))
        .route("/api/qr.svg", get(get_qr_svg))
        .route("/api/hello", any(api_hello))
        .route("/api/state", any(api_state))
        .route("/api/events", any(api_events))
        .route("/api/admin", any(api_admin))
        .route("/api/press", any(api_press))
        .route("/api/play", any(api_play))
        .route("/api/stop", any(api_stop))
        .route("/api/pause", any(api_pause))
        .route("/api/sp/action", any(api_sp_action))
        .route("/api/sp/seek", any(api_sp_seek))
        .route("/api/sp/volume", any(api_sp_volume))
        .route("/api/audio", any(api_audio))
        .route("/api/media", any(api_media))
        .route("/api/config", any(api_config))
        .route("/api/test", any(api_test))
        .route("/api/firewall", any(api_firewall))
        .route("/api/autostart", any(api_autostart))
        .route("/api/token", any(api_token))
        .route("/api/adminmode", any(api_adminmode))
        .route("/api/update/check", any(api_update_check))
        .route("/api/update/install", any(api_update_install))
        .route("/api/show", any(api_show))
        .route("/api/quit", any(api_quit))
        .with_state(state)
}

fn preflight() -> Response {
    let mut r = StatusCode::NO_CONTENT.into_response();
    cors_headers(&mut r);
    r
}

async fn get_deck() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")],
        DECK_HTML,
    )
        .into_response()
}

async fn get_settings(
    State(st): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if !check_local(addr, &headers, st.port) {
        return json_err(
            StatusCode::FORBIDDEN,
            format!("Настройки открываются только на ПК: http://localhost:{}/settings", st.port),
        );
    }
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")],
        SETTINGS_HTML,
    )
        .into_response()
}

async fn get_icon() -> Response {
    (
        [(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "max-age=86400")],
        ICON_SVG,
    )
        .into_response()
}

async fn get_manifest() -> Response {
    let m = serde_json::json!({
        "name": "PhoneDeck",
        "short_name": "PhoneDeck",
        "display": "standalone",
        "orientation": "any",
        "background_color": "#0b0d10",
        "theme_color": "#0b0d10",
        "start_url": "/",
        "icons": [{ "src": "/icon.svg", "sizes": "any", "type": "image/svg+xml" }]
    });
    ([(header::CONTENT_TYPE, "application/manifest+json")], Json(m)).into_response()
}

async fn get_font(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let bytes: Option<&'static [u8]> = match file.as_str() {
        "inter-cyrillic-opsz-normal.woff2" => Some(FONT_INTER_CYR),
        "inter-latin-opsz-normal.woff2" => Some(FONT_INTER_LAT),
        _ => None,
    };
    match bytes {
        Some(b) => (
            [(header::CONTENT_TYPE, "font/woff2"), (header::CACHE_CONTROL, "max-age=604800")],
            b,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn get_qr_svg(
    State(st): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !check_local(addr, &headers, st.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let text = q.get("data").map(|s| s.as_str()).unwrap_or("");
    if text.is_empty() || text.len() > 512 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(code) = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let image = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#0b0d0f"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(false)
        .build();
    (
        [(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-store")],
        image,
    )
        .into_response()
}

async fn auth_or_reject(
    st: &AppState,
    method: &Method,
    addr: SocketAddr,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<bool, Response> {
    if *method == Method::OPTIONS {
        return Err(preflight());
    }
    let tok = st.config.lock().await.token.clone();
    let (is_local, authed) = check_authed(addr, headers, query, &tok, st.port);
    if !authed {
        return Err(json_err(
            StatusCode::UNAUTHORIZED,
            "Ключ не подходит. Отсканируй QR-код в настройках на ПК заново",
        ));
    }
    Ok(is_local)
}

async fn api_hello(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    json_ok(serde_json::json!({ "name": hostname(), "version": VERSION }))
}

async fn api_state(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let (buttons, columns, show_sounds) = {
        let cfg = st.config.lock().await;
        (cfg.buttons.clone(), cfg.columns, cfg.show_sounds)
    };
    let (sounds, soundpad_ok): (Vec<SoundItem>, bool) = match st.soundpad.get_sounds().await {
        Ok(list) => (list, true),
        Err(_) => (Vec::new(), false),
    };
    let faceit = tokio::task::spawn_blocking(is_faceit_active)
        .await
        .unwrap_or(false);
    let sp_vol = if soundpad_ok {
        st.soundpad.get_volume().await
    } else {
        None
    };
    let audio = get_audio_state().await;
    json_ok(serde_json::json!({
        "buttons": buttons,
        "columns": columns,
        "showSounds": show_sounds,
        "sounds": sounds,
        "soundpadOk": soundpad_ok,
        "spVol": sp_vol,
        "faceit": faceit,
        "audio": audio,
    }))
}

struct ClientGuard {
    state: Arc<AppState>,
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.state.sse_count.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn api_events(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    st.sse_count.fetch_add(1, Ordering::SeqCst);
    *st.last_now.lock().await = String::new();
    *st.last_audio.lock().await = String::new();
    let rx = st.tx_events.subscribe();
    let guard = Arc::new(ClientGuard { state: st.clone() });

    let st_tick = st.clone();
    tokio::spawn(async move {
        tick_now_once(&st_tick).await;
    });

    let hello_stream = tokio_stream::once(Ok::<Event, Infallible>(
        Event::default().data(r#"{"type":"hello"}"#),
    ));
    let live_stream = BroadcastStream::new(rx).filter_map(move |msg| {
        let _keep = &guard;
        match msg {
            Ok(data) => Some(Ok::<Event, Infallible>(Event::default().data(data))),
            Err(_) => None,
        }
    });
    let stream = hello_stream.chain(live_stream);

    let mut r = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)).text("ping"))
        .into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    cors_headers(&mut r);
    r
}

#[derive(Serialize)]
struct PairLink {
    ip: String,
    app: String,
    web: String,
}

async fn cached_firewall(st: &AppState, fresh: bool) -> FirewallStatus {
    if !fresh {
        let guard = st.fw_cache.lock().await;
        if let Some((at, ref cached)) = *guard {
            if at.elapsed() < Duration::from_secs(20) {
                return cached.clone();
            }
        }
    }
    let port = st.port;
    let res = tokio::task::spawn_blocking(move || firewall_status(port))
        .await
        .unwrap_or(FirewallStatus {
            blocked: false,
            allowed: false,
            ok: false,
        });
    *st.fw_cache.lock().await = Some((Instant::now(), res.clone()));
    res
}

async fn cached_admin_task(st: &AppState, fresh: bool) -> bool {
    if !fresh {
        let guard = st.task_cache.lock().await;
        if let Some((at, val)) = *guard {
            if at.elapsed() < Duration::from_secs(20) {
                return val;
            }
        }
    }
    let val = tokio::task::spawn_blocking(admin_task_exists)
        .await
        .unwrap_or(false);
    *st.task_cache.lock().await = Some((Instant::now(), val));
    val
}

async fn api_admin(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if method == Method::OPTIONS {
        return preflight();
    }
    let is_local = match auth_or_reject(&st, &method, addr, &headers, &q).await {
        Ok(l) => l,
        Err(r) => return r,
    };
    if !is_local {
        return json_err(StatusCode::FORBIDDEN, "только с ПК");
    }
    if method != Method::GET {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "GET");
    }
    let cfg = st.config.lock().await.clone();
    let links: Vec<PairLink> = lan_ips()
        .into_iter()
        .map(|ip| PairLink {
            app: format!("phonedeck://pair?h={ip}:{}&t={}", st.port, cfg.token),
            web: format!("http://{ip}:{}/?t={}", st.port, cfg.token),
            ip,
        })
        .collect();
    let fw = cached_firewall(&st, false).await;
    let task = cached_admin_task(&st, false).await;
    let upd = st.update.lock().await.clone();
    let (elevated, autostart, faceit) = tokio::task::spawn_blocking(|| {
        (is_self_elevated(), autostart_enabled(), is_faceit_active())
    })
    .await
    .unwrap_or((false, false, false));

    json_ok(serde_json::json!({
        "links": links,
        "name": hostname(),
        "version": VERSION,
        "firewall": fw,
        "autostart": autostart,
        "phones": st.sse_count.load(Ordering::SeqCst),
        "faceit": faceit,
        "update": upd,
        "admin": {
            "mode": cfg.admin_mode,
            "elevated": elevated,
            "task": task,
        }
    }))
}

async fn run_button(st: &AppState, b: &Button) -> Result<(), (u16, String)> {
    match b.kind.as_str() {
        "hotkey" => {
            let keys = b.keys.as_deref().unwrap_or("");
            press_combo(keys)
                .await
                .map_err(|e| e.into_status_and_msg())
        }
        "chat" => {
            let text = b.text.as_deref().unwrap_or("");
            let scope = b.scope.as_deref().unwrap_or("all");
            send_chat(text, scope)
                .await
                .map_err(|e| e.into_status_and_msg())
        }
        "sp_stop" => st.soundpad.stop().await.map_err(|e| (500, e)),
        "sp_pause" => st.soundpad.toggle_pause().await.map_err(|e| (500, e)),
        "mic_mute" => {
            let a = toggle_mic_mute().await.map_err(|e| (500, e))?;
            if let Ok(j) = serde_json::to_string(&serde_json::json!({ "type": "audio", "audio": a })) {
                *st.last_audio.lock().await = j.clone();
                st.broadcast_json(j);
            }
            Ok(())
        }
        "sound" => {
            let target = b.sound.as_deref().unwrap_or("");
            let sounds = st.soundpad.get_sounds().await.map_err(|e| (500, e))?;
            let found = sounds
                .into_iter()
                .find(|x| x.title == target)
                .ok_or_else(|| (500, format!("Звук «{target}» не найден в Soundpad")))?;
            st.soundpad
                .play_sound(found.index, Some(found.title))
                .await
                .map_err(|e| (500, e))
        }
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
struct PressBody {
    id: Option<String>,
}

async fn api_press(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    let parsed: PressBody = serde_json::from_slice(&body).unwrap_or(PressBody { id: None });
    let id = parsed.id.unwrap_or_default();
    let btn = {
        let cfg = st.config.lock().await;
        cfg.buttons.iter().find(|x| x.id == id).cloned()
    };
    let Some(b) = btn else {
        return json_err(StatusCode::NOT_FOUND, "Кнопка не найдена — обнови пульт");
    };
    if let Err((code, msg)) = run_button(&st, &b).await {
        return json_err(
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            msg,
        );
    }
    if b.kind == "sound" {
        let st2 = st.clone();
        tokio::spawn(async move {
            tick_now_once(&st2).await;
        });
    }
    json_ok(serde_json::json!({ "ok": true }))
}

#[derive(Deserialize)]
struct PlayBody {
    index: Option<i64>,
}

async fn api_play(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    let parsed: PlayBody = serde_json::from_slice(&body).unwrap_or(PlayBody { index: None });
    let idx = parsed.index.unwrap_or(0);
    if idx < 1 {
        return json_err(StatusCode::BAD_REQUEST, "плохой индекс");
    }
    if let Err(e) = st.soundpad.play_sound(idx as u32, None).await {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    let st2 = st.clone();
    tokio::spawn(async move {
        tick_now_once(&st2).await;
    });
    json_ok(serde_json::json!({ "ok": true }))
}

fn spawn_tick_now(st: &Arc<AppState>) {
    let st2 = st.clone();
    tokio::spawn(async move {
        tick_now_once(&st2).await;
    });
}

async fn api_stop(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    match st.soundpad.stop().await {
        Ok(()) => {
            spawn_tick_now(&st);
            json_ok(serde_json::json!({ "ok": true }))
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_pause(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    match st.soundpad.toggle_pause().await {
        Ok(()) => {
            spawn_tick_now(&st);
            json_ok(serde_json::json!({ "ok": true }))
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct SpActionBody {
    action: Option<String>,
}

async fn api_sp_action(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    let parsed: SpActionBody = serde_json::from_slice(&body).unwrap_or(SpActionBody { action: None });
    let act = parsed.action.unwrap_or_default();
    let res = match act.as_str() {
        "prev" => st.soundpad.prev().await,
        "next" => st.soundpad.next().await,
        "random" => st.soundpad.random().await,
        "pause" => st.soundpad.toggle_pause().await,
        "stop" => st.soundpad.stop().await,
        _ => return json_err(StatusCode::BAD_REQUEST, "плохое действие"),
    };
    match res {
        Ok(()) => {
            spawn_tick_now(&st);
            json_ok(serde_json::json!({ "ok": true }))
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct SpSeekBody {
    ms: Option<u64>,
}

async fn api_sp_seek(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    let parsed: SpSeekBody = serde_json::from_slice(&body).unwrap_or(SpSeekBody { ms: None });
    let Some(ms) = parsed.ms else {
        return json_err(StatusCode::BAD_REQUEST, "нужна позиция ms");
    };
    match st.soundpad.seek_ms(ms).await {
        Ok(()) => {
            spawn_tick_now(&st);
            json_ok(serde_json::json!({ "ok": true }))
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct SpVolumeBody {
    volume: Option<u8>,
}

async fn api_sp_volume(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    let parsed: SpVolumeBody = serde_json::from_slice(&body).unwrap_or(SpVolumeBody { volume: None });
    let Some(vol) = parsed.volume else {
        return json_err(StatusCode::BAD_REQUEST, "нужна громкость");
    };
    match st.soundpad.set_volume(vol).await {
        Ok(()) => {
            spawn_tick_now(&st);
            json_ok(serde_json::json!({ "ok": true, "volume": vol.min(100) }))
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct AudioPatch {
    volume: Option<u8>,
    muted: Option<bool>,
    #[serde(rename = "micMuted")]
    mic_muted: Option<bool>,
}

async fn api_audio(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method == Method::GET {
        let a = get_audio_state().await;
        return json_ok(serde_json::json!(a));
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "GET/POST");
    }
    let parsed: AudioPatch = serde_json::from_slice(&body).unwrap_or(AudioPatch {
        volume: None,
        muted: None,
        mic_muted: None,
    });
    let a = set_audio_state(parsed.volume, parsed.muted, parsed.mic_muted).await;
    if let Ok(j) = serde_json::to_string(&serde_json::json!({ "type": "audio", "audio": a })) {
        *st.last_audio.lock().await = j.clone();
        st.broadcast_json(j);
    }
    json_ok(serde_json::json!(a))
}

#[derive(Deserialize)]
struct MediaActionBody {
    action: Option<String>,
}

async fn api_media(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = auth_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    if method != Method::POST {
        return json_err(StatusCode::METHOD_NOT_ALLOWED, "POST");
    }
    let parsed: MediaActionBody =
        serde_json::from_slice(&body).unwrap_or(MediaActionBody { action: None });
    let act = parsed.action.as_deref().unwrap_or("play_pause");
    let a = trigger_media_action(act).await;
    if let Ok(j) = serde_json::to_string(&serde_json::json!({ "type": "audio", "audio": a })) {
        *st.last_audio.lock().await = j.clone();
        st.broadcast_json(j);
    }
    json_ok(serde_json::json!(a))
}

async fn local_post_or_reject(
    st: &AppState,
    method: &Method,
    addr: SocketAddr,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<(), Response> {
    let is_local = auth_or_reject(st, method, addr, headers, query).await?;
    if !is_local {
        return Err(json_err(StatusCode::FORBIDDEN, "только с ПК"));
    }
    if *method != Method::POST {
        return Err(json_err(StatusCode::METHOD_NOT_ALLOWED, "POST"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigPatch {
    columns: Option<u8>,
    show_sounds: Option<bool>,
    auto_update: Option<bool>,
    buttons: Option<Vec<Button>>,
}

async fn api_config(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let patch: ConfigPatch = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };

    let cleaned_buttons = match patch.buttons {
        Some(list) => {
            let mut out = Vec::new();
            for b in list.into_iter().take(60) {
                match clean_button(&b) {
                    Ok(cb) => out.push(cb),
                    Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
                }
            }
            Some(out)
        }
        None => None,
    };

    let saved_buttons = {
        let mut cfg = st.config.lock().await;
        if let Some(c) = patch.columns.filter(|c| matches!(c, 3 | 4 | 5)) {
            cfg.columns = c;
        }
        if let Some(s) = patch.show_sounds {
            cfg.show_sounds = s;
        }
        if let Some(a) = patch.auto_update {
            cfg.auto_update = a;
            st.update.lock().await.auto = a;
        }
        if let Some(bs) = cleaned_buttons {
            cfg.buttons = bs;
        }
        if let Err(e) = save_config(&st.dir, &cfg) {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        cfg.buttons.clone()
    };

    st.broadcast_json(r#"{"type":"changed"}"#.into());
    json_ok(serde_json::json!({ "ok": true, "buttons": saved_buttons }))
}

#[derive(Deserialize)]
struct TestBody {
    button: Option<Button>,
    delay: Option<f64>,
}

async fn api_test(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let parsed: TestBody = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let raw = parsed.button.unwrap_or(Button {
        id: String::new(),
        label: String::new(),
        icon: String::new(),
        color: "#334155".into(),
        kind: "hotkey".into(),
        keys: None,
        sound: None,
        text: None,
        scope: None,
        wide: false,
    });
    let btn = match clean_button(&raw) {
        Ok(b) => b,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let delay_secs = parsed.delay.unwrap_or(0.0).clamp(0.0, 10.0);
    if delay_secs > 0.0 {
        let st2 = st.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(delay_secs)).await;
            let _ = run_button(&st2, &btn).await;
        });
        return json_ok(serde_json::json!({ "ok": true }));
    }
    match run_button(&st, &btn).await {
        Ok(()) => json_ok(serde_json::json!({ "ok": true })),
        Err((code, msg)) => json_err(
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            msg,
        ),
    }
}

async fn api_firewall(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let port = st.port;
    let _ = tokio::task::spawn_blocking(move || fix_firewall(port)).await;
    let fw = cached_firewall(&st, true).await;
    json_ok(serde_json::json!({ "firewall": fw }))
}

#[derive(Deserialize)]
struct OnBody {
    on: Option<bool>,
}

async fn api_autostart(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let b: OnBody = serde_json::from_slice(&body).unwrap_or(OnBody { on: None });
    let on = b.on.unwrap_or(false);
    let autostart = tokio::task::spawn_blocking(move || set_autostart(on))
        .await
        .unwrap_or(false);
    json_ok(serde_json::json!({ "autostart": autostart }))
}

async fn api_token(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    {
        let mut cfg = st.config.lock().await;
        cfg.token = gen_token();
        if let Err(e) = save_config(&st.dir, &cfg) {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    }
    json_ok(serde_json::json!({ "ok": true }))
}

async fn api_adminmode(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let b: OnBody = serde_json::from_slice(&body).unwrap_or(OnBody { on: None });
    let on = b.on.unwrap_or(false);
    let dir = st.dir.clone();
    let exe = std::env::current_exe().unwrap_or_else(|_| dir.join("PhoneDeck.exe"));

    let res = tokio::task::spawn_blocking(move || {
        if on {
            enable_admin_task(&exe, &dir)
        } else {
            disable_admin_task()
        }
    })
    .await
    .unwrap_or_else(|_| Err("Ошибка переключения прав".into()));

    if let Err(e) = res {
        return json_err(StatusCode::BAD_REQUEST, e);
    }

    {
        let mut cfg = st.config.lock().await;
        cfg.admin_mode = on;
        let _ = save_config(&st.dir, &cfg);
    }
    let _ = cached_admin_task(&st, true).await;

    let exe2 = std::env::current_exe().unwrap_or_else(|_| st.dir.join("PhoneDeck.exe"));
    relaunch_after_exit(&exe2, &st.dir, on);
    let ui_tx = st.ui_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let _ = ui_tx.send(UiCommand::QuitApp);
    });
    json_ok(serde_json::json!({ "ok": true, "restarting": true }))
}

async fn api_update_check(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let upd = check_update(&st.update, Some(&st.tx_events)).await;
    json_ok(serde_json::json!({ "update": upd }))
}

async fn api_update_install(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let current_state = st.update.lock().await.state.clone();
    if current_state != "available" {
        let upd = check_update(&st.update, Some(&st.tx_events)).await;
        if upd.state != "available" {
            let msg = if upd.error.is_empty() {
                "Новой версии нет".to_string()
            } else {
                upd.error
            };
            return json_err(StatusCode::BAD_REQUEST, msg);
        }
    }
    let upd_arc = st.update.clone();
    let dir = st.dir.clone();
    let tx = st.tx_events.clone();
    tokio::spawn(async move {
        let _ = install_update(&upd_arc, &dir, Some(&tx)).await;
    });
    json_ok(serde_json::json!({ "ok": true }))
}

async fn api_show(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let _ = st.ui_tx.send(UiCommand::ShowWindow);
    json_ok(serde_json::json!({ "ok": true }))
}

async fn api_quit(
    State(st): State<Arc<AppState>>,
    method: Method,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = local_post_or_reject(&st, &method, addr, &headers, &q).await {
        return r;
    }
    let ui_tx = st.ui_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = ui_tx.send(UiCommand::QuitApp);
    });
    json_ok(serde_json::json!({ "ok": true }))
}

pub async fn tick_now_once(st: &AppState) {
    if st.sse_count.load(Ordering::SeqCst) == 0 {
        return;
    }
    let (now_json, key, is_playing) = match st.soundpad.cmd("GetPlayStatus()", 800).await {
        Ok(raw) => {
            let s = raw.trim();
            let sp_vol = st.soundpad.get_volume().await;
            let vk = sp_vol.map(|v| v as i16).unwrap_or(-1);
            if s == "PLAYING" || s == "PAUSED" {
                let pos = st
                    .soundpad
                    .cmd("GetPlaybackPositionInMs()", 800)
                    .await
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let dur = st
                    .soundpad
                    .cmd("GetPlaybackDurationInMs()", 800)
                    .await
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let title = st.soundpad.last_title().await;
                let status = s.to_lowercase();
                let playing = status == "playing";
                let j = serde_json::json!({
                    "type": "now",
                    "status": status,
                    "pos": pos,
                    "dur": dur,
                    "title": title,
                    "spVol": sp_vol,
                })
                .to_string();
                let k = format!("{status}:{}:{}:{}", if playing { 0 } else { pos }, dur, vk);
                (j, k, playing)
            } else {
                let j = serde_json::json!({
                    "type": "now",
                    "status": "stopped",
                    "spVol": sp_vol,
                })
                .to_string();
                (j, format!("stopped:{}", vk), false)
            }
        }
        Err(_) => (r#"{"type":"now","status":"off"}"#.to_string(), "off".to_string(), false),
    };

    let mut last = st.last_now.lock().await;
    if is_playing || *last != key {
        *last = key;
        st.broadcast_json(now_json);
    }
    drop(last);

    let audio = get_audio_state().await;
    if let Ok(aj) = serde_json::to_string(&serde_json::json!({ "type": "audio", "audio": audio })) {
        let mut la = st.last_audio.lock().await;
        if *la != aj {
            *la = aj.clone();
            st.broadcast_json(aj);
        }
    }
}

pub fn create_state(
    dir: PathBuf,
    port: u16,
    ui_tx: mpsc::UnboundedSender<UiCommand>,
    just_updated: bool,
) -> Arc<AppState> {
    let cfg = load_config(&dir);
    let is_release = dir.join(".release").exists();
    let upd = UpdateInfo::new(is_release, cfg.auto_update, just_updated);
    let (tx_events, _) = broadcast::channel(64);
    Arc::new(AppState {
        dir,
        port,
        config: Mutex::new(cfg),
        soundpad: SoundpadClient::new(),
        update: Arc::new(Mutex::new(upd)),
        tx_events,
        sse_count: AtomicUsize::new(0),
        ui_tx,
        fw_cache: Mutex::new(None),
        task_cache: Mutex::new(None),
        last_now: Mutex::new(String::new()),
        last_audio: Mutex::new(String::new()),
    })
}
