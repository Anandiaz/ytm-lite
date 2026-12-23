//! System tray icon and context menu (Windows).

use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::model::AudioQuality;

const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon-32.rgba");

const ALL_QUALITIES: [AudioQuality; 3] = [
    AudioQuality::Low,
    AudioQuality::Normal,
    AudioQuality::High,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleVisible,
    PlayPause,
    Next,
    Previous,
    SetQuality(AudioQuality),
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
    quality_items: Vec<(AudioQuality, CheckMenuItem)>,
}

impl AppTray {
    pub fn new(initial_quality: AudioQuality) -> Result<Self, String> {
        let menu = Menu::new();
        let net_usage_item = MenuItem::new("Data sesi: 0 B", false, None);
        let show_hide = MenuItem::new("Show/Hide", true, None);
        let play_pause = MenuItem::new("Play/Pause", true, None);
        let next = MenuItem::new("Next", true, None);
        let prev = MenuItem::new("Previous", true, None);
        let quality_menu = Submenu::new("Kualitas Audio", true);
        let quit = MenuItem::new("Quit", true, None);

        let mut quality_items = Vec::with_capacity(ALL_QUALITIES.len());
        for q in ALL_QUALITIES {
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

        let icon = Icon::from_rgba(ICON_32_RGBA.to_vec(), 32, 32).map_err(|e| e.to_string())?;
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("YTM-rust — Sesi: 0 B")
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
            .set_tooltip(Some(format!("YTM-rust — Sesi: {formatted}")));
    }

    pub fn set_quality_checked(&self, q: AudioQuality) {
        for (item_q, item) in &self.quality_items {
            item.set_checked(*item_q == q);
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

    /// Drains pending tray menu and tray icon click events non-blockingly.
    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if let Some(action) = self.match_menu_id(&event.id) {
                actions.push(action);
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                actions.push(TrayAction::ToggleVisible);
            }
        }
        actions
    }
}
