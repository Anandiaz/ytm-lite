#![windows_subsystem = "windows"]

mod blocker;
mod config;
mod icon;
mod memory;
mod nav;
mod net_stats;
mod single_instance;
mod state;
mod tray;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{ResizeDirection, WindowBuilder},
};
#[cfg(target_os = "windows")]
use tao::platform::windows::WindowBuilderExtWindows;
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

#[cfg(target_os = "windows")]
use wry::WebViewBuilderExtWindows;

const ADBLOCK_JS: &str = include_str!("../inject/adblock.js");
const STYLE_CSS: &str = include_str!("../inject/style.css");
const TITLEBAR_JS: &str = include_str!("../inject/titlebar.js");
const SESSION_JS: &str = include_str!("../inject/session.js");

const DEFAULT_BROWSER_ARGS: &str = "\
--disable-features=msSmartScreenProtection,msWebOOUI,msPdfOOUI,Translate,OptimizationHints,MediaRouter,AutofillServerCommunication,SpareRendererForSitePerProcess \
--disable-background-networking \
--disable-component-update \
--disable-sync \
--disable-default-apps \
--no-first-run \
--renderer-process-limit=1 \
--disable-site-isolation-trials \
--enable-low-end-device-mode \
--disable-gpu";

#[derive(Debug)]
enum UserEvent {
    Menu(MenuEvent),
    Tray(TrayIconEvent),
    Ipc(String),
    NetUsage(u64),
}

fn user_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ytm-lite").join("webview")
}

fn build_style_injector_js(css: &str) -> String {
    let mut escaped = String::with_capacity(css.len() + 32);
    for ch in css.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\'' => escaped.push_str("\\'"),
            '\r' => {}
            '\n' => escaped.push_str("\\n"),
            '<' => escaped.push_str("\\x3c"),
            _ => escaped.push(ch),
        }
    }
    format!(
        "(function(){{try{{if(!/(^|\\.)youtube\\.com$/i.test(location.hostname))return;var css='{escaped}';var inject=function(){{try{{if(document.getElementById('ytm-lite-style'))return;var s=document.createElement('style');s.id='ytm-lite-style';s.textContent=css;(document.head||document.documentElement).appendChild(s);}}catch(_){{}}}};if(document.head||document.documentElement){{inject();}}document.addEventListener('DOMContentLoaded',inject,{{once:true}});}}catch(_){{}}}})();"
    )
}

fn main() -> wry::Result<()> {
    let _instance_guard = match single_instance::InstanceGuard::acquire() {
        Some(guard) => guard,
        None => return Ok(()),
    };

    let mut win_cfg = config::WindowConfig::load();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();

    let menu_proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event));
    })));

    let tray_proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event| {
        let _ = tray_proxy.send_event(UserEvent::Tray(event));
    }));

    let ipc_proxy = event_loop.create_proxy();
    let net_proxy = event_loop.create_proxy();
    let app_icon = icon::window_icon();

    let mut window_builder = WindowBuilder::new()
        .with_title("YTM Lite")
        .with_decorations(false)
        .with_resizable(true)
        .with_window_icon(app_icon.clone())
        .with_inner_size(PhysicalSize::new(win_cfg.width, win_cfg.height));

    #[cfg(target_os = "windows")]
    {
        window_builder = window_builder
            .with_taskbar_icon(app_icon)
            .with_undecorated_shadow(true);
    }

    if let (Some(x), Some(y)) = (win_cfg.x, win_cfg.y) {
        window_builder = window_builder.with_position(PhysicalPosition::new(x, y));
    }

    let window = window_builder
        .build(&event_loop)
        .expect("failed to build window");

    let app_tray = tray::AppTray::new(win_cfg.video_quality).expect("failed to create system tray");

    let data_dir = user_data_dir();
    std::fs::create_dir_all(&data_dir).ok();
    let mut web_context = WebContext::new(Some(data_dir));

    let mut current_track = state::LastTrack::load();
    let initial_url = current_track
        .as_ref()
        .map(state::LastTrack::startup_url)
        .unwrap_or_else(|| "https://music.youtube.com".to_string());

    let style_js = build_style_injector_js(STYLE_CSS);

    let mut builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&initial_url)
        .with_initialization_script(ADBLOCK_JS)
        .with_initialization_script(&style_js)
        .with_initialization_script(TITLEBAR_JS);

    if let Some(ref track) = current_track {
        let resume_js = format!(
            "try{{if(/(^|\\.)music\\.youtube\\.com$/i.test(location.hostname||''))window.__ytmResume={{videoId:'{}',timeSec:{},active:true}};}}catch(_){{}}",
            track.video_id, track.time_sec
        );
        builder = builder.with_initialization_script(&resume_js);
    }

    let quality_js = format!(
        "try{{if(/(^|\\.)music\\.youtube\\.com$/i.test(location.hostname||''))window.__ytmVideoQuality='{}';}}catch(_){{}}",
        win_cfg.video_quality.as_yt_key()
    );
    builder = builder.with_initialization_script(&quality_js);

    let mut builder = builder
        .with_initialization_script(SESSION_JS)
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().to_string()));
        })
        .with_navigation_handler(|url| {
            if nav::is_allowed_url(&url) {
                true
            } else {
                nav::open_external(&url);
                false
            }
        })
        .with_new_window_req_handler(|url, _features| {
            if nav::is_allowed_url(&url) {
                NewWindowResponse::Allow
            } else {
                nav::open_external(&url);
                NewWindowResponse::Deny
            }
        });

    #[cfg(target_os = "windows")]
    {
        let args = std::env::var("YTM_BROWSER_ARGS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BROWSER_ARGS.to_string());
        builder = builder.with_additional_browser_args(args.trim());
    }

    let webview = builder.build(&window)?;
    if let Err(err) = blocker::install(&webview) {
        eprintln!("ytm-lite: failed to install network blocker: {err}");
    }
    let _net_stats_guard = match net_stats::install(&webview, move |bytes| {
        let _ = net_proxy.send_event(UserEvent::NetUsage(bytes));
    }) {
        Ok(guard) => Some(guard),
        Err(err) => {
            eprintln!("ytm-lite: failed to install net usage tracker: {err}");
            None
        }
    };
    let mut is_visible = true;
    let mut last_track_save = Instant::now();
    let mut last_net_label = "0 B".to_string();
    if std::env::var("YTM_START_HIDDEN").ok().as_deref() == Some("1") {
        window.set_visible(false);
        memory::set_low(&webview);
        is_visible = false;
    }

    fn push_net_usage(webview: &wry::WebView, label: &str) {
        let _ = webview.evaluate_script(&format!(
            "try {{ if (window.__ytmSetNetUsage) window.__ytmSetNetUsage('{label}'); }} catch (_) {{}}"
        ));
    }

    let toggle_visibility = |window: &tao::window::Window,
                             webview: &wry::WebView,
                             is_visible: &mut bool,
                             win_cfg: &config::WindowConfig,
                             current_track: &Option<state::LastTrack>,
                             last_net_label: &str| {
        if *is_visible {
            win_cfg.save();
            if let Some(track) = current_track {
                track.save();
            }
            window.set_visible(false);
            memory::set_low(webview);
            *is_visible = false;
        } else {
            window.set_minimized(false);
            window.set_visible(true);
            window.set_focus();
            memory::set_normal(webview);
            push_net_usage(webview, last_net_label);
            *is_visible = true;
        }
    };

    event_loop.run(move |event, _, control_flow| {
        let _keep_guard = &_instance_guard;
        let _keep_net = &_net_stats_guard;
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    win_cfg.save();
                    if let Some(ref track) = current_track {
                        track.save();
                    }
                    window.set_visible(false);
                    memory::set_low(&webview);
                    is_visible = false;
                }
                WindowEvent::Resized(size)
                    if is_visible && !window.is_minimized() && !window.is_maximized() =>
                {
                    win_cfg.update_size(size.width, size.height);
                }
                WindowEvent::Moved(pos)
                    if is_visible && !window.is_minimized() && !window.is_maximized() =>
                {
                    win_cfg.update_position(pos.x, pos.y);
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Ipc(msg)) => match msg.as_str() {
                "win:drag" => {
                    let _ = window.drag_window();
                }
                "win:minimize" => {
                    window.set_minimized(true);
                }
                "win:maximize" => {
                    let next = !window.is_maximized();
                    window.set_maximized(next);
                    let _ = webview.evaluate_script(&format!(
                        "try {{ if (window.__ytmSetMaximized) window.__ytmSetMaximized({next}); }} catch (_) {{}}"
                    ));
                }
                "win:close" => {
                    win_cfg.save();
                    if let Some(ref track) = current_track {
                        track.save();
                    }
                    window.set_visible(false);
                    memory::set_low(&webview);
                    is_visible = false;
                }
                "win:resize:n" => {
                    let _ = window.drag_resize_window(ResizeDirection::North);
                }
                "win:resize:s" => {
                    let _ = window.drag_resize_window(ResizeDirection::South);
                }
                "win:resize:e" => {
                    let _ = window.drag_resize_window(ResizeDirection::East);
                }
                "win:resize:w" => {
                    let _ = window.drag_resize_window(ResizeDirection::West);
                }
                "win:resize:ne" => {
                    let _ = window.drag_resize_window(ResizeDirection::NorthEast);
                }
                "win:resize:nw" => {
                    let _ = window.drag_resize_window(ResizeDirection::NorthWest);
                }
                "win:resize:se" => {
                    let _ = window.drag_resize_window(ResizeDirection::SouthEast);
                }
                "win:resize:sw" => {
                    let _ = window.drag_resize_window(ResizeDirection::SouthWest);
                }
                s if s.starts_with("state:track:") => {
                    if let Some(track) =
                        state::LastTrack::from_ipc_payload(&s["state:track:".len()..])
                    {
                        let track_changed = current_track
                            .as_ref()
                            .is_none_or(|prev| prev.video_id != track.video_id);
                        if track_changed || last_track_save.elapsed() >= Duration::from_secs(15) {
                            track.save();
                            last_track_save = Instant::now();
                        }
                        current_track = Some(track);
                    }
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::NetUsage(bytes)) => {
                last_net_label = net_stats::format_bytes(bytes);
                app_tray.set_session_usage(&last_net_label);
                if is_visible {
                    push_net_usage(&webview, &last_net_label);
                }
            }
            Event::UserEvent(UserEvent::Menu(menu_event)) => {
                if let Some(action) = app_tray.match_menu_id(menu_event.id()) {
                    match action {
                        tray::TrayAction::ToggleVisible => {
                            toggle_visibility(
                                &window,
                                &webview,
                                &mut is_visible,
                                &win_cfg,
                                &current_track,
                                &last_net_label,
                            );
                        }
                        tray::TrayAction::PlayPause
                        | tray::TrayAction::Next
                        | tray::TrayAction::Previous => {
                            tray::run_media_action(&webview, action);
                        }
                        tray::TrayAction::SetQuality(quality) => {
                            win_cfg.video_quality = quality;
                            win_cfg.save();
                            app_tray.set_quality_checked(quality);
                            tray::apply_video_quality(&webview, quality);
                        }
                        tray::TrayAction::Quit => {
                            win_cfg.save();
                            if let Some(ref track) = current_track {
                                track.save();
                            }
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            })) => {
                toggle_visibility(
                    &window,
                    &webview,
                    &mut is_visible,
                    &win_cfg,
                    &current_track,
                    &last_net_label,
                );
            }
            _ => {}
        }
    });
}
