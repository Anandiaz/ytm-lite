use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{TrayIcon, TrayIconBuilder};

use crate::config::VideoQuality;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleVisible,
    PlayPause,
    Next,
    Previous,
    SetQuality(VideoQuality),
    Quit,
}

pub struct AppTray {
    tray_icon: TrayIcon,
    net_usage_item: MenuItem,
    show_hide_id: MenuId,
    play_pause_id: MenuId,
    next_id: MenuId,
    prev_id: MenuId,
    quit_id: MenuId,
    quality_items: Vec<(VideoQuality, CheckMenuItem)>,
}

impl AppTray {
    pub fn new(initial_quality: VideoQuality) -> Result<Self, String> {
        let menu = Menu::new();
        let net_usage_item = MenuItem::new("Data sesi: 0 B", false, None);
        let show_hide = MenuItem::new("Show/Hide", true, None);
        let play_pause = MenuItem::new("Play/Pause", true, None);
        let next = MenuItem::new("Next", true, None);
        let prev = MenuItem::new("Previous", true, None);
        let quality_menu = Submenu::new("Kualitas Video", true);
        let quit = MenuItem::new("Quit", true, None);

        let mut quality_items = Vec::with_capacity(VideoQuality::ALL.len());
        for &q in VideoQuality::ALL {
            let item = CheckMenuItem::new(q.label(), true, q == initial_quality, None);
            quality_menu.append(&item).map_err(|e| e.to_string())?;
            quality_items.push((q, item));
        }

        menu.append(&net_usage_item).map_err(|e| e.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| e.to_string())?;
        menu.append(&show_hide).map_err(|e| e.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| e.to_string())?;
        menu.append(&play_pause).map_err(|e| e.to_string())?;
        menu.append(&next).map_err(|e| e.to_string())?;
        menu.append(&prev).map_err(|e| e.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| e.to_string())?;
        menu.append(&quality_menu).map_err(|e| e.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| e.to_string())?;
        menu.append(&quit).map_err(|e| e.to_string())?;

        let icon = crate::icon::tray_icon()?;
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("YTM Lite — Sesi: 0 B")
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self {
            tray_icon,
            net_usage_item,
            show_hide_id: show_hide.id().clone(),
            play_pause_id: play_pause.id().clone(),
            next_id: next.id().clone(),
            prev_id: prev.id().clone(),
            quit_id: quit.id().clone(),
            quality_items,
        })
    }

    pub fn set_session_usage(&self, formatted: &str) {
        self.net_usage_item
            .set_text(format!("Data sesi: {formatted}"));
        let _ = self
            .tray_icon
            .set_tooltip(Some(format!("YTM Lite — Sesi: {formatted}")));
    }

    pub fn set_quality_checked(&self, selected: VideoQuality) {
        for (q, item) in &self.quality_items {
            item.set_checked(*q == selected);
        }
    }

    pub fn match_menu_id(&self, id: &MenuId) -> Option<TrayAction> {
        if id == &self.show_hide_id {
            Some(TrayAction::ToggleVisible)
        } else if id == &self.play_pause_id {
            Some(TrayAction::PlayPause)
        } else if id == &self.next_id {
            Some(TrayAction::Next)
        } else if id == &self.prev_id {
            Some(TrayAction::Previous)
        } else if id == &self.quit_id {
            Some(TrayAction::Quit)
        } else {
            self.quality_items
                .iter()
                .find(|(_, item)| item.id() == id)
                .map(|(q, _)| TrayAction::SetQuality(*q))
        }
    }
}

pub fn run_media_action(webview: &wry::WebView, action: TrayAction) {
    let script = match action {
        TrayAction::PlayPause => {
            "try { if (window.__ytmClearResume) window.__ytmClearResume(); var el = document.querySelector('ytmusic-player-bar #play-pause-button'); if (el) el.click(); } catch (_) {}"
        }
        TrayAction::Next => {
            "try { var el = document.querySelector('ytmusic-player-bar .next-button'); if (el) el.click(); } catch (_) {}"
        }
        TrayAction::Previous => {
            "try { var el = document.querySelector('ytmusic-player-bar .previous-button'); if (el) el.click(); } catch (_) {}"
        }
        TrayAction::ToggleVisible | TrayAction::SetQuality(_) | TrayAction::Quit => return,
    };

    let _ = webview.evaluate_script(script);
}

pub fn apply_video_quality(webview: &wry::WebView, quality: VideoQuality) {
    let key = quality.as_yt_key();
    let script = format!(
        "try {{ if (window.__ytmSetVideoQuality) window.__ytmSetVideoQuality('{key}'); }} catch (_) {{}}"
    );
    let _ = webview.evaluate_script(&script);
}
