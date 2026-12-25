#![windows_subsystem = "windows"]

mod config;
mod server;
mod soundpad;
mod updater;
mod win;

use crate::config::{app_dir, load_config};
use crate::server::{build_router, create_state, tick_now_once, UiCommand};
use crate::updater::{check_update, install_update};
use crate::win::{
    admin_task_exists, cleanup_old_exe, consume_relaunching, is_self_elevated, local_app_data_wv2,
    migrate_admin_task_if_needed, open_external, set_dark_titlebar, start_admin_task,
    wait_for_pid_exit,
};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Icon as WindowIcon, Window, WindowBuilder};
use tokio::sync::mpsc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIconImg, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebView, WebViewBuilder};

const ICON_BYTES: &[u8] = include_bytes!("../icon.ico");

#[derive(Debug, Clone)]
enum UserEvent {
    ShowWindow,
    Quit,
    TrayClick,
    Menu(tray_icon::menu::MenuId),
}

fn port_listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(250),
    )
    .is_ok()
}

fn send_show_request(port: u16) {
    if let Ok(mut s) = TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(800),
    ) {
        let req = format!(
            "POST /api/show HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = s.write_all(req.as_bytes());
        let mut buf = [0u8; 64];
        let _ = s.read(&mut buf);
    }
}

fn load_icons() -> (Option<TrayIconImg>, Option<WindowIcon>) {
    let Ok(img) = image::load_from_memory_with_format(ICON_BYTES, image::ImageFormat::Ico) else {
        return (None, None);
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let raw = rgba.into_raw();
    let tray = TrayIconImg::from_rgba(raw.clone(), w, h).ok();
    let win = WindowIcon::from_rgba(raw, w, h).ok();
    (tray, win)
}

fn create_settings_window(
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    web_ctx: &mut WebContext,
    port: u16,
    win_icon: Option<WindowIcon>,
) -> Option<(Window, WebView)> {
    let mut wb = WindowBuilder::new()
        .with_title("PhoneDeck")
        .with_inner_size(LogicalSize::new(1220.0, 860.0))
        .with_min_inner_size(LogicalSize::new(920.0, 640.0))
        .with_visible(false);
    if let Some(ic) = win_icon {
        wb = wb.with_window_icon(Some(ic));
    }
    let window = wb.build(target).ok()?;
    set_dark_titlebar(window.hwnd());

    let url = format!("http://localhost:{port}/settings");
    let local_prefix1 = format!("http://localhost:{port}/");
    let local_prefix2 = format!("http://127.0.0.1:{port}/");

    let wv = WebViewBuilder::with_web_context(web_ctx)
        .with_url(&url)
        .with_background_color((14, 17, 20, 255))
        .with_navigation_handler(move |nav_url| {
            if nav_url.starts_with(&local_prefix1) || nav_url.starts_with(&local_prefix2) {
                true
            } else {
                if nav_url.starts_with("https://") || nav_url.starts_with("http://") {
                    open_external(&nav_url);
                }
                false
            }
        })
        .with_new_window_req_handler(|new_url| {
            if new_url.starts_with("https://") || new_url.starts_with("http://") {
                open_external(&new_url);
            }
            false
        })
        .build(&window)
        .ok()?;

    window.set_visible(true);
    window.set_focus();
    Some((window, wv))
}

fn wait_pid_arg(args: &[String]) -> Option<u32> {
    let i = args.iter().position(|a| a == "--wait-pid")?;
    args.get(i + 1)?.parse::<u32>().ok()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let background = args.iter().any(|a| a == "--background");
    let updated = args.iter().any(|a| a == "--updated");
    let wait_pid = wait_pid_arg(&args);
    let port: u16 = std::env::var("PD_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8777);

    let dir = app_dir();
    if let Some(wpid) = wait_pid {
        wait_for_pid_exit(wpid, Duration::from_secs(10));
    }
    if consume_relaunching(&dir) {
        for _ in 0..45 {
            if !port_listening(port) {
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    cleanup_old_exe(&dir);
    let exe = std::env::current_exe().unwrap_or_else(|_| dir.join("PhoneDeck.exe"));
    migrate_admin_task_if_needed(&exe, &dir);

    if port_listening(port) {
        if !background {
            send_show_request(port);
        }
        return;
    }

    let cfg = load_config(&dir);
    if cfg.admin_mode && !is_self_elevated() && admin_task_exists() {
        if start_admin_task() {
            for _ in 0..60 {
                if port_listening(port) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if !background && port_listening(port) {
                send_show_request(port);
            }
            return;
        }
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiCommand>();
    let state = create_state(dir.clone(), port, ui_tx, updated);

    let proxy_ui = proxy.clone();
    let state_rt = state.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async move {
            // Relay UI commands from HTTP handlers to Tao event loop
            let proxy_cmd = proxy_ui.clone();
            tokio::spawn(async move {
                while let Some(cmd) = ui_rx.recv().await {
                    let ev = match cmd {
                        UiCommand::ShowWindow => UserEvent::ShowWindow,
                        UiCommand::QuitApp => UserEvent::Quit,
                    };
                    let _ = proxy_cmd.send_event(ev);
                }
            });

            // Soundpad now-playing 1s ticker
            let st_tick = state_rt.clone();
            tokio::spawn(async move {
                let mut intv = tokio::time::interval(Duration::from_secs(1));
                loop {
                    intv.tick().await;
                    tick_now_once(&st_tick).await;
                }
            });

            // Auto-update checker (6s after start, then every 2h)
            let st_upd = state_rt.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(6)).await;
                loop {
                    let info = check_update(&st_upd.update, Some(&st_upd.tx_events)).await;
                    if info.is_release
                        && info.auto
                        && info.state == "available"
                        && st_upd.sse_count.load(Ordering::SeqCst) == 0
                    {
                        let _ = install_update(&st_upd.update, &st_upd.dir, Some(&st_upd.tx_events)).await;
                    }
                    tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
                }
            });

            let router = build_router(state_rt.clone());
            let addr = SocketAddr::from(([0, 0, 0, 0], port));
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => {
                    let _ = axum::serve(
                        listener,
                        router.into_make_service_with_connect_info::<SocketAddr>(),
                    )
                    .await;
                }
                Err(_) => {
                    let _ = proxy_ui.send_event(UserEvent::Quit);
                }
            }
        });
    });

    // Wait briefly for HTTP listener before opening window
    for _ in 0..40 {
        if port_listening(port) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let (tray_ico, win_ico) = load_icons();
    let menu = Menu::new();
    let item_open = MenuItem::new("Открыть PhoneDeck", true, None);
    let item_quit = MenuItem::new("Выключить PhoneDeck", true, None);
    let open_id = item_open.id().clone();
    let quit_id = item_quit.id().clone();
    let _ = menu.append(&item_open);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_quit);

    let mut tray_builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("PhoneDeck — пульт с телефона");
    if let Some(ic) = tray_ico {
        tray_builder = tray_builder.with_icon(ic);
    }
    let _tray = tray_builder.build().ok();

    let proxy_menu = proxy.clone();
    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
        let _ = proxy_menu.send_event(UserEvent::Menu(ev.id));
    }));

    let proxy_tray = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } = ev
        {
            let _ = proxy_tray.send_event(UserEvent::TrayClick);
        }
    }));

    let mut web_ctx = WebContext::new(Some(local_app_data_wv2()));
    let mut ui: Option<(Window, WebView)> = None;

    if !background {
        ui = create_settings_window(&event_loop, &mut web_ctx, port, win_ico.clone());
    }

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(ue) => match ue {
                UserEvent::ShowWindow | UserEvent::TrayClick => {
                    if let Some((ref w, _)) = ui {
                        w.set_visible(true);
                        w.set_minimized(false);
                        w.set_focus();
                    } else {
                        ui = create_settings_window(target, &mut web_ctx, port, win_ico.clone());
                    }
                }
                UserEvent::Menu(id) => {
                    if id == open_id {
                        let _ = proxy.send_event(UserEvent::ShowWindow);
                    } else if id == quit_id {
                        *control_flow = ControlFlow::Exit;
                    }
                }
                UserEvent::Quit => {
                    *control_flow = ControlFlow::Exit;
                }
            },
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some((ref w, _)) = ui {
                    w.set_visible(false);
                }
            }
            _ => {}
        }
    });
}
