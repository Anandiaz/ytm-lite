use tray_icon::menu::{Menu, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleVisible,
    PlayPause,
    Next,
    Previous,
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
}

impl AppTray {
    pub fn new() -> Result<Self, String> {
        let menu = Menu::new();
        let net_usage_item = MenuItem::new("Data sesi: 0 B", false, None);
        let show_hide = MenuItem::new("Show/Hide", true, None);
        let play_pause = MenuItem::new("Play/Pause", true, None);
        let next = MenuItem::new("Next", true, None);
        let prev = MenuItem::new("Previous", true, None);
        let quit = MenuItem::new("Quit", true, None);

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
        })
    }

    pub fn set_session_usage(&self, formatted: &str) {
        self.net_usage_item
            .set_text(format!("Data sesi: {formatted}"));
        let _ = self
            .tray_icon
            .set_tooltip(Some(format!("YTM Lite — Sesi: {formatted}")));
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
            None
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
        TrayAction::ToggleVisible | TrayAction::Quit => return,
    };

    let _ = webview.evaluate_script(script);
}
