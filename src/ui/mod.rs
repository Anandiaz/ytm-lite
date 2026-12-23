use std::collections::{HashMap, HashSet};

use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, Rect,
    ResizeDirection, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureId, TextureOptions,
    Vec2, ViewportCommand, pos2, vec2,
};

use crate::model::{
    AppState, AudioQuality, ListenMode, ListenRole, NowPlayingTab, Screen, SearchFilter, Track,
    UiAction, format_bytes, format_time,
};
use crate::theme;

const SIDEBAR_WIDTH: f32 = 220.0;
const TOPBAR_HEIGHT: f32 = 58.0;
const PLAYER_HEIGHT: f32 = 72.0;
pub const MAX_THUMB_TEXTURES: usize = 60;

struct CachedTex {
    handle: TextureHandle,
    byte_size: usize,
    last_used: u64,
}

/// Bounded LRU cache of GPU thumbnail textures (`<= MAX_THUMB_TEXTURES`)
/// matching the core thread's `ThumbCache`, freeing evicted textures automatically.
pub struct ThumbTextureCache {
    max_entries: usize,
    tick: u64,
    used_bytes: usize,
    entries: HashMap<String, CachedTex>,
    pending: HashSet<String>,
}

impl Default for ThumbTextureCache {
    fn default() -> Self {
        Self::new(MAX_THUMB_TEXTURES)
    }
}

impl ThumbTextureCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            tick: 0,
            used_bytes: 0,
            entries: HashMap::new(),
            pending: HashSet::new(),
        }
    }

    pub fn used_mb(&self) -> f32 {
        self.used_bytes as f32 / (1024.0 * 1024.0)
    }

    pub fn insert_rgba(
        &mut self,
        ctx: &egui::Context,
        url: String,
        width: usize,
        height: usize,
        rgba: &[u8],
    ) {
        self.pending.remove(&url);
        if width == 0 || height == 0 || rgba.len() != width * height * 4 {
            return;
        }

        if let Some(old) = self.entries.remove(&url) {
            self.used_bytes = self.used_bytes.saturating_sub(old.byte_size);
        }

        while self.entries.len() >= self.max_entries {
            let oldest_key = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                if let Some(evicted) = self.entries.remove(&k) {
                    self.used_bytes = self.used_bytes.saturating_sub(evicted.byte_size);
                }
            } else {
                break;
            }
        }

        self.tick = self.tick.wrapping_add(1);
        let img = egui::ColorImage::from_rgba_unmultiplied([width, height], rgba);
        let handle = ctx.load_texture(format!("thumb:{url}"), img, TextureOptions::LINEAR);
        let byte_size = width * height * 4;
        self.used_bytes = self.used_bytes.saturating_add(byte_size);
        self.entries.insert(
            url,
            CachedTex {
                handle,
                byte_size,
                last_used: self.tick,
            },
        );
    }

    pub fn get_or_request(
        &mut self,
        url: Option<&str>,
        large: bool,
        actions: &mut Vec<UiAction>,
    ) -> Option<TextureId> {
        let url = url?.trim();
        if url.is_empty() {
            return None;
        }
        if let Some(entry) = self.entries.get_mut(url) {
            self.tick = self.tick.wrapping_add(1);
            entry.last_used = self.tick;
            return Some(entry.handle.id());
        }
        if !self.pending.contains(url) {
            self.pending.insert(url.to_owned());
            actions.push(UiAction::RequestThumb {
                url: url.to_owned(),
                large,
            });
        }
        None
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.used_bytes = 0;
    }
}

pub fn render_app(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    let ctx = ui.ctx().clone();

    // Lazily load Windows CJK fallback font ONCE only when CJK content actually arrives.
    if !state.cjk_font_loaded && state.has_cjk_content() {
        theme::try_load_windows_cjk_font(&ctx);
        state.cjk_font_loaded = true;
    }

    state.settings.cache_used_mb = thumbs.used_mb();
    handle_frameless_resize_edges(&ctx);

    // Bottom player bar spans full width across all screens
    egui::Panel::bottom("player_bar")
        .exact_size(PLAYER_HEIGHT)
        .frame(
            Frame::new()
                .fill(theme::BG_PLAYER)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .inner_margin(Margin::ZERO),
        )
        .show(ui, |ui| render_player_bar(ui, state, thumbs, actions));

    if state.screen == Screen::NowPlaying {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BG_MAIN).inner_margin(Margin::ZERO))
            .show(ui, |ui| render_now_playing(ui, state, thumbs, actions));
        return;
    }

    // Left sidebar
    egui::Panel::left("sidebar")
        .exact_size(SIDEBAR_WIDTH)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(theme::BG_SIDEBAR)
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x1F, 0x1F, 0x1F)))
                .inner_margin(Margin::symmetric(12, 14)),
        )
        .show(ui, |ui| render_sidebar(ui, state, actions));

    // Main area (top frameless header + optional toast banner + active screen content)
    egui::CentralPanel::default()
        .frame(Frame::new().fill(theme::BG_MAIN).inner_margin(Margin::ZERO))
        .show(ui, |ui| {
            let full = ui.max_rect();
            let glow_color = match state.screen {
                Screen::Playlist => Color32::from_rgb(0x17, 0x2A, 0x45),
                Screen::Genre => Color32::from_rgb(0x2A, 0x16, 0x35),
                Screen::Search => Color32::from_rgb(0x1F, 0x15, 0x2E),
                Screen::Library => Color32::from_rgb(0x14, 0x2B, 0x24),
                Screen::Settings => Color32::from_rgb(0x1A, 0x1A, 0x1F),
                _ => Color32::from_rgb(0x3A, 0x0C, 0x18),
            };
            paint_vertical_gradient(
                ui.painter(),
                Rect::from_min_size(full.min, vec2(full.width(), 240.0)),
                glow_color,
                theme::BG_MAIN,
            );

            render_top_header(ui, state, actions);
            render_status_banner(ui, state);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin {
                            left: 32,
                            right: 32,
                            top: 12,
                            bottom: 24,
                        })
                        .show(ui, |ui| match state.screen {
                            Screen::Home => render_home(ui, state, thumbs, actions),
                            Screen::Explore => render_explore(ui, state, thumbs, actions),
                            Screen::Genre => render_genre(ui, state, thumbs, actions),
                            Screen::Library => render_library(ui, state, thumbs, actions),
                            Screen::Search => render_search(ui, state, thumbs, actions),
                            Screen::Playlist => render_playlist(ui, state, thumbs, actions),
                            Screen::Settings => render_settings(ui, state, actions),
                            Screen::NowPlaying => {}
                        });
                });
        });
}

fn render_status_banner(ui: &mut egui::Ui, state: &mut AppState) {
    let Some((msg, is_error)) = state.status_banner.clone() else {
        return;
    };
    let (bg, border, text_color) = if is_error {
        (
            Color32::from_rgb(0x3B, 0x12, 0x19),
            Color32::from_rgb(0x99, 0x1B, 0x1B),
            Color32::from_rgb(0xFC, 0xA5, 0xA5),
        )
    } else {
        (
            Color32::from_rgb(0x10, 0x2B, 0x1B),
            theme::RAM_GREEN_BORDER,
            theme::RAM_GREEN_TEXT,
        )
    };

    Frame::new()
        .inner_margin(Margin::symmetric(32, 4))
        .show(ui, |ui| {
            Frame::new()
                .fill(bg)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&msg).size(12.5).color(text_color));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (x_rect, x_resp) =
                                ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                            if x_resp.hovered() {
                                ui.painter().rect_filled(
                                    x_rect,
                                    CornerRadius::same(4),
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 24),
                                );
                            }
                            let c = x_rect.center();
                            let d = 4.0;
                            let stroke = Stroke::new(1.4, text_color);
                            ui.painter()
                                .line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], stroke);
                            ui.painter()
                                .line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], stroke);
                            if x_resp.clicked() {
                                state.clear_banner();
                            }
                        });
                    });
                });
        });
}

fn handle_frameless_resize_edges(ctx: &egui::Context) {
    let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if is_maximized {
        return;
    }

    let rect = ctx.content_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };

    const EDGE: f32 = 5.0;
    let left = pos.x <= rect.left() + EDGE;
    let right = pos.x >= rect.right() - EDGE;
    let top = pos.y <= rect.top() + EDGE;
    let bottom = pos.y >= rect.bottom() - EDGE;

    let dir = match (left, right, top, bottom) {
        (true, _, true, _) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
        (_, true, true, _) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
        (true, _, _, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
        (_, true, _, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
        (true, _, _, _) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
        (_, true, _, _) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
        (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
        (_, _, _, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
        _ => None,
    };

    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
        }
    }
}

fn render_sidebar(ui: &mut egui::Ui, state: &mut AppState, actions: &mut Vec<UiAction>) {
    // Brand header
    ui.horizontal(|ui| {
        let (icon_rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
        let p = ui.painter();
        p.circle_filled(icon_rect.center(), 13.0, theme::ACCENT_RED);
        let c = icon_rect.center();
        p.add(egui::Shape::convex_polygon(
            vec![
                pos2(c.x - 3.5, c.y - 5.0),
                pos2(c.x - 3.5, c.y + 5.0),
                pos2(c.x + 5.5, c.y),
            ],
            Color32::WHITE,
            Stroke::NONE,
        ));
        ui.add_space(4.0);
        ui.label(
            RichText::new("YTM-rust")
                .size(16.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        Frame::new()
            .fill(Color32::from_rgba_unmultiplied(0xFF, 0x00, 0x33, 38))
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(0xFF, 0x00, 0x33, 85),
            ))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("RUST")
                        .size(9.0)
                        .strong()
                        .color(theme::ACCENT_RED_SOFT),
                );
            });
    });

    ui.add_space(18.0);

    let nav_items = [
        ("Beranda", Screen::Home),
        ("Jelajahi", Screen::Explore),
        ("Koleksi", Screen::Library),
        ("Pengaturan", Screen::Settings),
    ];

    for (label, target) in nav_items {
        let active = state.screen == target
            || (target == Screen::Explore && state.screen == Screen::Genre);
        let (row_rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
        let fill = if active {
            theme::BG_HOVER
        } else if resp.hovered() {
            Color32::from_rgb(0x14, 0x14, 0x14)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(row_rect, CornerRadius::same(8), fill);
        }
        if active {
            let bar = Rect::from_center_size(
                pos2(row_rect.left() + 5.0, row_rect.center().y),
                vec2(3.0, 20.0),
            );
            ui.painter()
                .rect_filled(bar, CornerRadius::same(2), theme::ACCENT_RED);
        }
        let text_color = if active || resp.hovered() {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        ui.painter().text(
            pos2(row_rect.left() + 18.0, row_rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(14.0),
            text_color,
        );
        if resp.clicked() {
            state.navigate(target);
            match target {
                Screen::Home => actions.push(UiAction::LoadHome),
                Screen::Explore if !state.explore_loaded => actions.push(UiAction::LoadExplore),
                Screen::Library => actions.push(UiAction::LoadLibrary),
                _ => {}
            }
        }
        ui.add_space(2.0);
    }

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(10.0);

    let refresh_btn = egui::Button::new(
        RichText::new("Muat ulang Beranda")
            .size(13.0)
            .color(theme::TEXT_PRIMARY),
    )
    .fill(Color32::from_rgb(0x1D, 0x1D, 0x1D))
    .stroke(Stroke::new(1.0, Color32::from_rgb(0x2F, 0x2F, 0x2F)))
    .corner_radius(CornerRadius::same(18))
    .min_size(vec2(ui.available_width(), 34.0));
    if ui.add(refresh_btn).clicked() {
        state.is_loading = true;
        actions.push(UiAction::LoadHome);
    }

    ui.add_space(14.0);

    egui::ScrollArea::vertical().show(ui, |ui| {
        if state.playlists.is_empty() {
            let msg = if state.is_authenticated {
                "Belum ada playlist tersimpan."
            } else {
                "Masuk di Pengaturan untuk melihat playlist Anda."
            };
            ui.add_space(4.0);
            ui.label(RichText::new(msg).size(11.5).color(theme::TEXT_MUTED));
        }
        for i in 0..state.playlists.len() {
            let active = state.screen == Screen::Playlist && state.active_playlist_idx == i;
            let (id, title, sub) = (
                state.playlists[i].id.clone(),
                state.playlists[i].title.clone(),
                state.playlists[i].subtitle.clone(),
            );
            let resp = Frame::new()
                .fill(if active {
                    theme::BG_HOVER
                } else {
                    Color32::TRANSPARENT
                })
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(&title)
                            .size(13.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(RichText::new(&sub).size(11.0).color(theme::TEXT_MUTED));
                })
                .response
                .interact(Sense::click());

            if resp.clicked() {
                state.active_playlist_idx = i;
                state.active_playlist_title = title.clone();
                state.active_playlist_subtitle = sub;
                state.navigate(Screen::Playlist);
                actions.push(UiAction::LoadPlaylist(id));
            }
            ui.add_space(4.0);
        }
    });
}

fn render_top_header(ui: &mut egui::Ui, state: &mut AppState, actions: &mut Vec<UiAction>) {
    let (header_rect, drag_resp) = ui.allocate_exact_size(
        vec2(ui.available_width(), TOPBAR_HEIGHT),
        Sense::click_and_drag(),
    );

    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if drag_resp.double_clicked() {
        let is_max = ui
            .ctx()
            .input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!is_max));
    }

    let inner = header_rect.shrink2(vec2(24.0, 10.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.horizontal_centered(|ui| {
            // Search input + submit button
            let mut submit_search = false;
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 18))
                .stroke(Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 38),
                ))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let edit = egui::TextEdit::singleline(&mut state.search_query)
                            .hint_text("Telusuri lagu, album, artis, atau lirik...")
                            .frame(Frame::NONE)
                            .desired_width(320.0);
                        let resp = ui.add(edit);
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            submit_search = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Cari").size(12.0).color(theme::TEXT_SECONDARY),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE),
                            )
                            .clicked()
                        {
                            submit_search = true;
                        }
                    });
                });

            if submit_search && !state.search_query.trim().is_empty() {
                state.is_loading = true;
                state.navigate(Screen::Search);
                actions.push(UiAction::Search {
                    query: state.search_query.trim().to_owned(),
                    filter: state.search_filter,
                });
            }

            if state.is_loading {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Memuat...")
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                render_window_controls(ui, actions);
                ui.add_space(10.0);
                if state.settings.show_metrics {
                    render_metric_pills(ui, state);
                    ui.add_space(8.0);
                }
                if state.listen.role != ListenRole::Off {
                    let count = state.listen.members.len().max(1);
                    let pill_label = match state.listen.role {
                        ListenRole::Host => format!("Host ({count})"),
                        ListenRole::Guest => format!("Listen ({count})"),
                        ListenRole::Off => String::new(),
                    };
                    let pill_resp = Frame::new()
                        .fill(theme::RAM_GREEN_BG)
                        .stroke(Stroke::new(1.0, theme::RAM_GREEN_BORDER))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(9, 4))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(pill_label)
                                    .size(11.0)
                                    .strong()
                                    .color(theme::RAM_GREEN_TEXT),
                            );
                        })
                        .response
                        .interact(Sense::click());
                    if pill_resp
                        .on_hover_text("Buka pengaturan Listen Together")
                        .clicked()
                    {
                        state.navigate(Screen::Settings);
                    }
                    ui.add_space(8.0);
                }
                render_account_avatar(ui, state);
            });
        });
    });
}

fn render_account_avatar(ui: &mut egui::Ui, state: &mut AppState) {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    let p = ui.painter();
    let avatar_bg = if state.is_authenticated {
        Color32::from_rgb(0xE8, 0x5D, 0x4A)
    } else {
        Color32::from_rgb(0x3A, 0x3A, 0x3A)
    };
    p.circle_filled(rect.center(), 14.0, avatar_bg);
    p.circle_stroke(
        rect.center(),
        14.0,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 60)),
    );
    let initial = state
        .account_name
        .chars()
        .next()
        .unwrap_or('Y')
        .to_uppercase()
        .to_string();
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(13.0),
        Color32::WHITE,
    );
    if resp.on_hover_text(&state.account_name).clicked() {
        state.navigate(Screen::Settings);
    }
}

fn render_metric_pills(ui: &mut egui::Ui, state: &AppState) {
    Frame::new()
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 18))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 34),
        ))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("↓ {}", format_bytes(state.session_bytes)))
                    .size(11.0)
                    .color(theme::TEXT_SECONDARY),
            );
        });

    ui.add_space(6.0);

    let ram_label = if state.ram_mb_display > 0.0 {
        format!("RAM {:.0} MB", state.ram_mb_display)
    } else {
        "Native Rust".to_string()
    };
    Frame::new()
        .fill(theme::RAM_GREEN_BG)
        .stroke(Stroke::new(1.0, theme::RAM_GREEN_BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(ram_label)
                    .size(11.0)
                    .strong()
                    .color(theme::RAM_GREEN_TEXT),
            );
        });
}

fn render_window_controls(ui: &mut egui::Ui, actions: &mut Vec<UiAction>) {
    let is_max = ui
        .ctx()
        .input(|i| i.viewport().maximized.unwrap_or(false));

    // Close (X) — vector icon, red hover
    let (close_rect, close_resp) = ui.allocate_exact_size(vec2(38.0, 32.0), Sense::click());
    if close_resp.hovered() {
        ui.painter().rect_filled(
            close_rect,
            CornerRadius::same(4),
            Color32::from_rgb(0xE8, 0x11, 0x23),
        );
    }
    let cc = close_rect.center();
    let cd = 4.5;
    let close_stroke = Stroke::new(1.3, Color32::WHITE);
    ui.painter()
        .line_segment([pos2(cc.x - cd, cc.y - cd), pos2(cc.x + cd, cc.y + cd)], close_stroke);
    ui.painter()
        .line_segment([pos2(cc.x + cd, cc.y - cd), pos2(cc.x - cd, cc.y + cd)], close_stroke);
    if close_resp.on_hover_text("Tutup").clicked() {
        actions.push(UiAction::CloseWindow);
    }

    // Maximize / Restore — vector icon
    let (max_rect, max_resp) = ui.allocate_exact_size(vec2(38.0, 32.0), Sense::click());
    if max_resp.hovered() {
        ui.painter().rect_filled(
            max_rect,
            CornerRadius::same(4),
            Color32::from_rgb(0x2A, 0x2A, 0x2A),
        );
    }
    let mc = max_rect.center();
    let win_stroke = Stroke::new(1.2, theme::TEXT_PRIMARY);
    if is_max {
        let back_sq = Rect::from_center_size(pos2(mc.x + 1.5, mc.y - 1.5), vec2(7.0, 7.0));
        let front_sq = Rect::from_center_size(pos2(mc.x - 1.5, mc.y + 1.5), vec2(7.0, 7.0));
        ui.painter().line_segment([back_sq.left_top(), back_sq.right_top()], win_stroke);
        ui.painter().line_segment([back_sq.right_top(), back_sq.right_bottom()], win_stroke);
        ui.painter()
            .rect_stroke(front_sq, 0.0, win_stroke, StrokeKind::Middle);
    } else {
        let sq = Rect::from_center_size(mc, vec2(9.0, 9.0));
        ui.painter()
            .rect_stroke(sq, 0.0, win_stroke, StrokeKind::Middle);
    }
    if max_resp
        .on_hover_text(if is_max { "Restore" } else { "Maximize" })
        .clicked()
    {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!is_max));
    }

    // Minimize — vector icon
    let (min_rect, min_resp) = ui.allocate_exact_size(vec2(38.0, 32.0), Sense::click());
    if min_resp.hovered() {
        ui.painter().rect_filled(
            min_rect,
            CornerRadius::same(4),
            Color32::from_rgb(0x2A, 0x2A, 0x2A),
        );
    }
    let lc = min_rect.center();
    ui.painter()
        .line_segment([pos2(lc.x - 5.0, lc.y), pos2(lc.x + 5.0, lc.y)], win_stroke);
    if min_resp.on_hover_text("Minimize").clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

fn attach_track_context_menu(
    resp: &egui::Response,
    track: &Track,
    actions: &mut Vec<UiAction>,
) {
    resp.context_menu(|ui| {
        if ui.button("Putar berikutnya (sebelum Mix)").clicked() {
            actions.push(UiAction::PlayNext(track.clone()));
            ui.close();
        }
        if ui.button("Tambahkan ke antrean").clicked() {
            actions.push(UiAction::AddToQueue(track.clone()));
            ui.close();
        }
    });
}

fn render_play_next_button(ui: &mut egui::Ui, track: &Track, actions: &mut Vec<UiAction>) {
    let btn = egui::Button::new(RichText::new("+").size(13.0).color(theme::TEXT_SECONDARY))
        .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 16))
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(11))
        .min_size(vec2(22.0, 22.0));
    if ui
        .add(btn)
        .on_hover_text("Putar berikutnya (sebelum Mix)")
        .clicked()
    {
        actions.push(UiAction::PlayNext(track.clone()));
    }
}

fn render_home(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    // Mood chips
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for idx in 0..state.moods.len() {
            let mood = state.moods[idx];
            let active = state.selected_mood == idx;
            let btn = egui::Button::new(RichText::new(mood).size(13.0).color(if active {
                theme::BG_MAIN
            } else {
                theme::TEXT_PRIMARY
            }))
            .fill(if active { Color32::WHITE } else { theme::CHIP_BG })
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(vec2(64.0, 32.0));
            if ui.add(btn).clicked() {
                state.selected_mood = idx;
                if idx > 0 {
                    let aliases: &[&str] = match mood {
                        "Santai" => &["santai", "chill", "relax"],
                        "Energi" => &["energi", "energize", "workout", "energy"],
                        "Fokus" => &["fokus", "focus"],
                        "Senang" => &["senang", "feel good", "happy"],
                        "Romansa" => &["romansa", "romance"],
                        "Tidur" => &["tidur", "sleep"],
                        _ => &[],
                    };
                    let mood_lower = mood.to_ascii_lowercase();
                    let matched_genre = state.explore_genres.iter().find(|g| {
                        let gl = g.name.to_ascii_lowercase();
                        gl.contains(&mood_lower) || aliases.iter().any(|a| gl.contains(a))
                    });
                    if let Some(g) = matched_genre {
                        actions.push(UiAction::LoadGenre {
                            id: g.id.clone(),
                            name: g.name.clone(),
                        });
                    } else {
                        state.search_query = mood.to_owned();
                        state.search_filter = SearchFilter::Playlists;
                        state.is_loading = true;
                        state.navigate(Screen::Search);
                        actions.push(UiAction::Search {
                            query: format!("{mood} playlist"),
                            filter: SearchFilter::Playlists,
                        });
                    }
                }
            }
        }
    });

    ui.add_space(22.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Putar cepat")
                .size(22.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        if state.home_is_personalized {
            ui.add_space(8.0);
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(0xFF, 0x00, 0x33, 38))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Sesuai akun Anda")
                            .size(11.0)
                            .color(theme::ACCENT_RED_SOFT),
                    );
                });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let refresh = egui::Button::new(
                RichText::new("Segarkan")
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            )
            .fill(theme::CHIP_BG)
            .corner_radius(CornerRadius::same(14))
            .min_size(vec2(76.0, 26.0));
            if ui.add(refresh).clicked() {
                state.is_loading = true;
                actions.push(UiAction::LoadHome);
            }
        });
    });
    ui.add_space(12.0);

    // 2-column quick picks grid
    let avail = ui.available_width();
    let card_w = ((avail - 16.0) * 0.5).max(260.0);
    let picks = state.quick_picks.clone();
    let mut clicked_track: Option<Track> = None;

    egui::Grid::new("quick_picks_grid")
        .num_columns(2)
        .spacing(vec2(16.0, 10.0))
        .show(ui, |ui| {
            for (idx, track) in picks.iter().enumerate() {
                let tex = thumbs.get_or_request(track.thumbnail_url.as_deref(), false, actions);
                let resp = Frame::new()
                    .fill(if idx == 0 {
                        theme::BG_HOVER
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 10)
                    })
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(card_w - 16.0);
                        ui.horizontal(|ui| {
                            paint_cover_art(
                                ui,
                                vec2(50.0, 50.0),
                                track.accent_rgb,
                                track.accent_rgb_2,
                                6,
                                tex,
                            );
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&track.title)
                                        .size(14.0)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} • {}",
                                        track.artist, track.plays_label
                                    ))
                                    .size(12.0)
                                    .color(theme::TEXT_SECONDARY),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                render_play_next_button(ui, track, actions);
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(track.duration_text())
                                        .size(12.0)
                                        .color(theme::TEXT_MUTED),
                                );
                            });
                        });
                    })
                    .response
                    .interact(Sense::click());

                attach_track_context_menu(&resp, track, actions);
                if resp.clicked() {
                    clicked_track = Some(track.clone());
                }
                if idx % 2 == 1 {
                    ui.end_row();
                }
            }
        });

    if let Some(t) = clicked_track {
        if state.settings.auto_mix {
            state.player.queue = vec![t.clone()];
        } else {
            state.player.queue = state.quick_picks.clone();
        }
        state.play_track(t.clone());
        actions.push(UiAction::PlayTrack(t));
    }

    ui.add_space(26.0);
    ui.label(
        RichText::new("Mix untuk Anda")
            .size(22.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.add_space(12.0);

    let mixes = state.mixes.clone();
    let mix_w = ((avail - 48.0) / 4.0).clamp(160.0, 230.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
        for mix in &mixes {
            let tex = thumbs.get_or_request(mix.thumbnail_url.as_deref(), false, actions);
            let resp = ui
                .vertical(|ui| {
                    ui.set_width(mix_w);
                    paint_cover_art(
                        ui,
                        vec2(mix_w, mix_w * 0.82),
                        mix.accent_rgb,
                        mix.accent_rgb_2,
                        8,
                        tex,
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(&mix.title)
                            .size(14.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(&mix.subtitle)
                            .size(12.0)
                            .color(theme::TEXT_MUTED),
                    );
                })
                .response
                .interact(Sense::click());

            if resp.clicked() {
                state.active_playlist_title = mix.title.clone();
                state.active_playlist_subtitle = mix.subtitle.clone();
                state.active_playlist_cover = mix.thumbnail_url.clone();
                state.is_loading = true;
                state.navigate(Screen::Playlist);
                actions.push(UiAction::LoadPlaylist(mix.id.clone()));
            }
        }
    });
}

fn render_explore(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Jelajahi")
                .size(28.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let refresh = egui::Button::new(
                RichText::new("Segarkan")
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
            )
            .fill(theme::CHIP_BG)
            .corner_radius(CornerRadius::same(14))
            .min_size(vec2(76.0, 28.0));
            if ui.add(refresh).clicked() {
                actions.push(UiAction::LoadExplore);
            }
        });
    });
    ui.add_space(18.0);

    if !state.explore_loaded && state.explore_new_releases.is_empty() {
        ui.label(
            RichText::new("Memuat rilis baru, suasana & genre, serta lagu tren...")
                .size(13.0)
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    let avail = ui.available_width();

    // Section 1: New releases (albums & singles)
    if !state.explore_new_releases.is_empty() {
        ui.label(
            RichText::new("Album & Single Baru")
                .size(20.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(10.0);

        let mixes = state.explore_new_releases.clone();
        let card_w = ((avail - 48.0) / 4.0).clamp(160.0, 220.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
            for mix in &mixes {
                let tex = thumbs.get_or_request(mix.thumbnail_url.as_deref(), false, actions);
                let resp = ui
                    .vertical(|ui| {
                        ui.set_width(card_w);
                        paint_cover_art(
                            ui,
                            vec2(card_w, card_w * 0.82),
                            mix.accent_rgb,
                            mix.accent_rgb_2,
                            8,
                            tex,
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(&mix.title)
                                .size(13.5)
                                .strong()
                                .color(theme::TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(&mix.subtitle)
                                .size(11.5)
                                .color(theme::TEXT_MUTED),
                        );
                    })
                    .response
                    .interact(Sense::click());

                if resp.clicked() {
                    state.active_playlist_title = mix.title.clone();
                    state.active_playlist_subtitle = mix.subtitle.clone();
                    state.active_playlist_cover = mix.thumbnail_url.clone();
                    state.is_loading = true;
                    state.navigate(Screen::Playlist);
                    actions.push(UiAction::LoadPlaylist(mix.id.clone()));
                }
            }
        });
        ui.add_space(24.0);
    }

    // Section 2: Moods & Genres chips
    if !state.explore_genres.is_empty() {
        ui.label(
            RichText::new("Suasana & Genre")
                .size(20.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(10.0);

        let genres = state.explore_genres.clone();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for g in &genres {
                let accent = Color32::from_rgb(g.accent_rgb[0], g.accent_rgb[1], g.accent_rgb[2]);
                let (rect, resp) = ui.allocate_exact_size(vec2(148.0, 42.0), Sense::click());
                let fill = if resp.hovered() {
                    theme::BG_HOVER
                } else {
                    theme::BG_CARD
                };
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(8), fill);
                let stripe = Rect::from_min_max(rect.left_top(), pos2(rect.left() + 5.0, rect.bottom()));
                ui.painter().rect_filled(
                    stripe,
                    CornerRadius {
                        nw: 8,
                        sw: 8,
                        ne: 0,
                        se: 0,
                    },
                    accent,
                );
                ui.painter().text(
                    pos2(rect.left() + 14.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &g.name,
                    egui::FontId::proportional(13.0),
                    theme::TEXT_PRIMARY,
                );
                if resp.clicked() {
                    actions.push(UiAction::LoadGenre {
                        id: g.id.clone(),
                        name: g.name.clone(),
                    });
                }
            }
        });
        ui.add_space(24.0);
    }

    // Section 3: Trending tracks & new music videos
    if !state.explore_trending.is_empty() {
        ui.label(
            RichText::new("Sedang Tren & Video Baru")
                .size(20.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(10.0);

        let card_w = ((avail - 16.0) * 0.5).max(260.0);
        let tracks = state.explore_trending.clone();
        let mut clicked_track: Option<Track> = None;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(12.0, 10.0);
            for track in &tracks {
                let tex = thumbs.get_or_request(track.thumbnail_url.as_deref(), false, actions);
                let resp = Frame::new()
                    .fill(theme::BG_CARD)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(card_w - 16.0);
                        ui.horizontal(|ui| {
                            paint_cover_art(
                                ui,
                                vec2(44.0, 44.0),
                                track.accent_rgb,
                                track.accent_rgb_2,
                                5,
                                tex,
                            );
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&track.title)
                                        .size(13.5)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                );
                                let sub = if track.plays_label.is_empty() {
                                    track.artist.clone()
                                } else {
                                    format!("{} • {}", track.artist, track.plays_label)
                                };
                                ui.label(RichText::new(sub).size(11.5).color(theme::TEXT_MUTED));
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                render_play_next_button(ui, track, actions);
                            });
                        });
                    })
                    .response
                    .interact(Sense::click());
                attach_track_context_menu(&resp, track, actions);
                if resp.clicked() {
                    clicked_track = Some(track.clone());
                }
            }
        });

        if let Some(t) = clicked_track {
            state.player.queue = state.explore_trending.clone();
            state.play_track(t.clone());
            actions.push(UiAction::PlayTrack(t));
        }
    }
}

fn render_mix_card_grid(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    cards: &[crate::model::MixCard],
    avail_width: f32,
    actions: &mut Vec<UiAction>,
) {
    let card_w = ((avail_width - 48.0) / 4.0).clamp(160.0, 220.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
        for mix in cards {
            let tex = thumbs.get_or_request(mix.thumbnail_url.as_deref(), false, actions);
            let resp = ui
                .vertical(|ui| {
                    ui.set_width(card_w);
                    paint_cover_art(
                        ui,
                        vec2(card_w, card_w * 0.82),
                        mix.accent_rgb,
                        mix.accent_rgb_2,
                        8,
                        tex,
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(&mix.title)
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(&mix.subtitle)
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                })
                .response
                .interact(Sense::click());

            if resp.clicked() {
                state.active_playlist_title = mix.title.clone();
                state.active_playlist_subtitle = mix.subtitle.clone();
                state.active_playlist_cover = mix.thumbnail_url.clone();
                state.is_loading = true;
                state.navigate(Screen::Playlist);
                actions.push(UiAction::LoadPlaylist(mix.id.clone()));
            }
        }
    });
}

fn render_genre(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    let back_btn = egui::Button::new(
        RichText::new("← Jelajahi")
            .size(12.5)
            .color(theme::TEXT_PRIMARY),
    )
    .fill(theme::CHIP_BG)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(16))
    .min_size(vec2(96.0, 30.0));
    if ui.add(back_btn).clicked() {
        state.navigate(Screen::Explore);
        if !state.explore_loaded {
            actions.push(UiAction::LoadExplore);
        }
        return;
    }

    ui.add_space(12.0);
    let title = if state.active_genre_name.trim().is_empty() {
        "Genre".to_string()
    } else {
        state.active_genre_name.clone()
    };
    ui.label(
        RichText::new(title)
            .size(28.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.label(
        RichText::new("Suasana & Genre • YouTube Music")
            .size(12.5)
            .color(theme::TEXT_MUTED),
    );
    ui.add_space(18.0);

    if state.genre_sections.is_empty() {
        let msg = if state.is_loading {
            "Memuat playlist untuk genre ini..."
        } else {
            "Belum ada playlist untuk genre ini."
        };
        ui.label(RichText::new(msg).size(13.0).color(theme::TEXT_MUTED));
        return;
    }

    let avail = ui.available_width();
    let sections = state.genre_sections.clone();
    for section in &sections {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(&section.title)
                    .size(20.0)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            );
            if let Some(ref sub_id) = section.subgenre_id {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let more_btn = egui::Button::new(
                        RichText::new("Lihat semua")
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                    )
                    .fill(theme::CHIP_BG)
                    .corner_radius(CornerRadius::same(14))
                    .min_size(vec2(88.0, 26.0));
                    if ui.add(more_btn).clicked() {
                        actions.push(UiAction::LoadGenre {
                            id: sub_id.clone(),
                            name: section.title.clone(),
                        });
                    }
                });
            }
        });
        ui.add_space(10.0);
        render_mix_card_grid(ui, state, thumbs, &section.playlists, avail, actions);
        ui.add_space(24.0);
    }
}

fn render_library(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    ui.label(
        RichText::new("Koleksi")
            .size(28.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.add_space(12.0);

    if !state.is_authenticated {
        Frame::new()
            .fill(theme::BG_CARD)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Masuk untuk menyinkronkan Koleksi YouTube Music")
                        .size(16.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Mode tanpa login tetap bisa mencari dan memutar lagu. Untuk memuat Playlist & Lagu yang Disukai, tambahkan Cookie di Pengaturan > Akun.",
                    )
                    .size(13.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(12.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Buka Pengaturan Akun")
                                .size(13.0)
                                .strong()
                                .color(theme::BG_MAIN),
                        )
                        .fill(Color32::WHITE)
                        .corner_radius(CornerRadius::same(18))
                        .min_size(vec2(170.0, 34.0)),
                    )
                    .clicked()
                {
                    state.navigate(Screen::Settings);
                }
            });
        ui.add_space(20.0);
    }

    ui.label(
        RichText::new("Playlist tersimpan")
            .size(18.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.add_space(10.0);

    let playlists = state.playlists.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(14.0, 14.0);
        for (idx, pl) in playlists.iter().enumerate() {
            let resp = Frame::new()
                .fill(theme::BG_CARD)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(180.0);
                    ui.label(
                        RichText::new(&pl.title)
                            .size(14.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&pl.subtitle)
                            .size(12.0)
                            .color(theme::TEXT_MUTED),
                    );
                })
                .response
                .interact(Sense::click());
            if resp.clicked() {
                state.active_playlist_idx = idx;
                state.active_playlist_title = pl.title.clone();
                state.active_playlist_subtitle = pl.subtitle.clone();
                state.is_loading = true;
                state.navigate(Screen::Playlist);
                actions.push(UiAction::LoadPlaylist(pl.id.clone()));
            }
        }
    });

    if !state.liked_tracks.is_empty() {
        ui.add_space(22.0);
        ui.label(
            RichText::new("Lagu yang disukai")
                .size(18.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(10.0);

        let liked = state.liked_tracks.clone();
        let mut clicked: Option<Track> = None;
        for track in &liked {
            let tex = thumbs.get_or_request(track.thumbnail_url.as_deref(), false, actions);
            let resp = Frame::new()
                .fill(Color32::TRANSPARENT)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        paint_cover_art(
                            ui,
                            vec2(42.0, 42.0),
                            track.accent_rgb,
                            track.accent_rgb_2,
                            4,
                            tex,
                        );
                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&track.title)
                                    .size(14.0)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(&track.artist)
                                    .size(12.0)
                                    .color(theme::TEXT_SECONDARY),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            render_play_next_button(ui, track, actions);
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(track.duration_text())
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                        });
                    });
                })
                .response
                .interact(Sense::click());
            attach_track_context_menu(&resp, track, actions);
            if resp.clicked() {
                clicked = Some(track.clone());
            }
        }
        if let Some(t) = clicked {
            state.player.queue = state.liked_tracks.clone();
            state.play_track(t.clone());
            actions.push(UiAction::PlayTrack(t));
        }
    }
}

fn render_search(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    let filters = [
        ("Semua", SearchFilter::All),
        ("Lagu", SearchFilter::Songs),
        ("Album", SearchFilter::Albums),
        ("Artis", SearchFilter::Artists),
        ("Playlist", SearchFilter::Playlists),
    ];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (label, f) in filters {
            let active = state.search_filter == f;
            let btn = egui::Button::new(RichText::new(label).size(13.0).color(if active {
                theme::BG_MAIN
            } else {
                theme::TEXT_PRIMARY
            }))
            .fill(if active { Color32::WHITE } else { theme::CHIP_BG })
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(16))
            .min_size(vec2(66.0, 32.0));
            if ui.add(btn).clicked() {
                state.search_filter = f;
                if !state.search_query.trim().is_empty() {
                    state.is_loading = true;
                    actions.push(UiAction::Search {
                        query: state.search_query.trim().to_owned(),
                        filter: f,
                    });
                }
            }
        }
    });

    ui.add_space(20.0);
    ui.label(
        RichText::new("Hasil teratas")
            .size(20.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.add_space(10.0);

    let top_track = state.search_results.first().cloned();
    let top_title = top_track
        .as_ref()
        .map(|t| t.title.clone())
        .unwrap_or_else(|| {
            if state.search_query.trim().is_empty() {
                "Pencarian".to_string()
            } else {
                state.search_query.trim().to_string()
            }
        });
    let top_sub = top_track
        .as_ref()
        .map(|t| format!("{} • {}", t.artist, t.album))
        .unwrap_or_else(|| "Ketik kata kunci lalu tekan Enter".to_string());
    let top_tex = top_track
        .as_ref()
        .and_then(|t| thumbs.get_or_request(t.thumbnail_url.as_deref(), false, actions));
    let (c1, c2) = top_track
        .as_ref()
        .map(|t| (t.accent_rgb, t.accent_rgb_2))
        .unwrap_or(([0x1D, 0x4E, 0xD8], [0xBE, 0x12, 0x3C]));

    Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                paint_cover_art(ui, vec2(88.0, 88.0), c1, c2, 10, top_tex);
                ui.add_space(18.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(top_title)
                            .size(24.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(top_sub)
                            .size(13.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let play_btn = egui::Button::new(
                            RichText::new("▶  Putar")
                                .size(13.0)
                                .strong()
                                .color(theme::BG_MAIN),
                        )
                        .fill(Color32::WHITE)
                        .corner_radius(CornerRadius::same(18))
                        .min_size(vec2(100.0, 34.0));
                        if ui.add(play_btn).clicked()
                            && let Some(first) = state.search_results.first().cloned()
                        {
                            if state.settings.auto_mix {
                                state.player.queue = vec![first.clone()];
                            } else {
                                state.player.queue = state.search_results.clone();
                            }
                            state.play_track(first.clone());
                            actions.push(UiAction::PlayTrack(first));
                        }
                    });
                });
            });
        });

    ui.add_space(22.0);
    ui.label(
        RichText::new("Lagu")
            .size(20.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.add_space(10.0);

    let results = state.search_results.clone();
    let playlists = state.search_playlists.clone();
    if results.is_empty() && playlists.is_empty() {
        ui.label(
            RichText::new("Belum ada hasil. Coba kata kunci lain.")
                .size(13.0)
                .color(theme::TEXT_MUTED),
        );
        return;
    }

    if !results.is_empty() {
        let mut clicked: Option<Track> = None;
        for (i, track) in results.iter().enumerate() {
            let tex = thumbs.get_or_request(track.thumbnail_url.as_deref(), false, actions);
            let resp = Frame::new()
                .fill(if i == 0 {
                    theme::BG_HOVER
                } else {
                    Color32::TRANSPARENT
                })
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        paint_cover_art(
                            ui,
                            vec2(44.0, 44.0),
                            track.accent_rgb,
                            track.accent_rgb_2,
                            4,
                            tex,
                        );
                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&track.title)
                                    .size(14.0)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} • {} • {}",
                                    track.artist, track.album, track.plays_label
                                ))
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            render_play_next_button(ui, track, actions);
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(track.duration_text())
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                        });
                    });
                })
                .response
                .interact(Sense::click());

            attach_track_context_menu(&resp, track, actions);
            if resp.clicked() {
                clicked = Some(track.clone());
            }
        }
        if let Some(t) = clicked {
            if state.settings.auto_mix {
                state.player.queue = vec![t.clone()];
            } else {
                state.player.queue = state.search_results.clone();
            }
            state.play_track(t.clone());
            actions.push(UiAction::PlayTrack(t));
        }
    }

    if !playlists.is_empty() {
        if !results.is_empty() {
            ui.add_space(24.0);
        }
        ui.label(
            RichText::new("Playlist & Album")
                .size(20.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(10.0);
        let avail = ui.available_width();
        render_mix_card_grid(ui, state, thumbs, &playlists, avail, actions);
    }
}

fn render_playlist(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    let cover_url = state
        .active_playlist_cover
        .as_deref()
        .or_else(|| {
            state
                .playlist_tracks
                .first()
                .and_then(|t| t.thumbnail_url.as_deref())
        })
        .map(str::to_owned);
    let cover_tex = thumbs.get_or_request(cover_url.as_deref(), true, actions);
    let pl_title = if !state.active_playlist_title.is_empty() {
        state.active_playlist_title.clone()
    } else {
        state
            .playlists
            .get(state.active_playlist_idx)
            .map(|p| p.title.clone())
            .unwrap_or_else(|| "Playlist".to_string())
    };
    let pl_sub = if !state.active_playlist_subtitle.is_empty() {
        state.active_playlist_subtitle.clone()
    } else {
        format!("{} lagu", state.playlist_tracks.len())
    };

    ui.horizontal(|ui| {
        paint_cover_art(
            ui,
            vec2(176.0, 176.0),
            [0x25, 0x63, 0xEB],
            [0xBE, 0x12, 0x3C],
            10,
            cover_tex,
        );
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.add_space(8.0);
            ui.label(
                RichText::new("PLAYLIST")
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            ui.label(
                RichText::new(&pl_title)
                    .size(34.0)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(&pl_sub)
                    .size(13.0)
                    .color(theme::TEXT_SECONDARY),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                let play_all = egui::Button::new(
                    RichText::new("▶  Putar semua")
                        .size(14.0)
                        .strong()
                        .color(theme::BG_MAIN),
                )
                .fill(Color32::WHITE)
                .corner_radius(CornerRadius::same(20))
                .min_size(vec2(140.0, 38.0));
                if ui.add(play_all).clicked()
                    && let Some(first) = state.playlist_tracks.first().cloned()
                {
                    state.player.queue = state.playlist_tracks.clone();
                    state.play_track(first.clone());
                    actions.push(UiAction::PlayTrack(first));
                }

                let shuffle = egui::Button::new(
                    RichText::new("Acak")
                        .size(14.0)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::CHIP_BG)
                .stroke(Stroke::new(1.0, Color32::from_rgb(0x3A, 0x3A, 0x3A)))
                .corner_radius(CornerRadius::same(20))
                .min_size(vec2(96.0, 38.0));
                if ui.add(shuffle).clicked() && !state.playlist_tracks.is_empty() {
                    let mut reversed = state.playlist_tracks.clone();
                    reversed.reverse();
                    if let Some(first) = reversed.first().cloned() {
                        state.player.queue = reversed;
                        state.play_track(first.clone());
                        actions.push(UiAction::PlayTrack(first));
                    }
                }
            });
        });
    });

    ui.add_space(24.0);
    ui.separator();
    ui.add_space(8.0);

    let playing_id = state
        .player
        .current_track
        .as_ref()
        .map(|t| t.id.clone())
        .unwrap_or_default();
    let tracks = state.playlist_tracks.clone();
    let mut clicked: Option<Track> = None;

    for (idx, track) in tracks.iter().enumerate() {
        let is_current = track.id == playing_id;
        let tex = thumbs.get_or_request(track.thumbnail_url.as_deref(), false, actions);
        let resp = Frame::new()
            .fill(if is_current {
                theme::BG_HOVER
            } else {
                Color32::TRANSPARENT
            })
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let num_text = if is_current {
                        "▶".to_string()
                    } else {
                        format!("{}", idx + 1)
                    };
                    ui.add_sized(
                        vec2(24.0, 40.0),
                        egui::Label::new(RichText::new(num_text).size(13.0).color(if is_current {
                            theme::ACCENT_RED
                        } else {
                            theme::TEXT_MUTED
                        })),
                    );
                    paint_cover_art(
                        ui,
                        vec2(40.0, 40.0),
                        track.accent_rgb,
                        track.accent_rgb_2,
                        4,
                        tex,
                    );
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(&track.title)
                                .size(14.0)
                                .strong()
                                .color(if is_current {
                                    theme::ACCENT_RED_SOFT
                                } else {
                                    theme::TEXT_PRIMARY
                                }),
                        );
                        ui.label(
                            RichText::new(&track.artist)
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        render_play_next_button(ui, track, actions);
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(track.duration_text())
                                .size(13.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(32.0);
                        ui.label(
                            RichText::new(&track.album)
                                .size(13.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
                });
            })
            .response
            .interact(Sense::click());

        attach_track_context_menu(&resp, track, actions);
        if resp.clicked() {
            clicked = Some(track.clone());
        }
    }

    if let Some(t) = clicked {
        state.player.queue = state.playlist_tracks.clone();
        state.play_track(t.clone());
        actions.push(UiAction::PlayTrack(t));
    }
}

fn render_now_playing(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    let full = ui.max_rect();
    let top_glow = state
        .player
        .current_track
        .as_ref()
        .map(|t| {
            Color32::from_rgb(
                t.accent_rgb[0] / 3,
                t.accent_rgb[1] / 3,
                t.accent_rgb[2] / 3,
            )
        })
        .unwrap_or(Color32::from_rgb(0x45, 0x0F, 0x23));

    paint_vertical_gradient(
        ui.painter(),
        full,
        top_glow,
        Color32::from_rgb(0x05, 0x05, 0x07),
    );

    // Minimal top bar with collapse + drag + controls
    let (bar_rect, drag_resp) =
        ui.allocate_exact_size(vec2(full.width(), TOPBAR_HEIGHT), Sense::click_and_drag());
    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if drag_resp.double_clicked() {
        let is_max = ui
            .ctx()
            .input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!is_max));
    }

    let bar_inner = bar_rect.shrink2(vec2(24.0, 10.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar_inner), |ui| {
        ui.horizontal_centered(|ui| {
            let (back_rect, back_resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
            let back_bg = if back_resp.hovered() {
                Color32::from_rgb(0x2E, 0x2E, 0x2E)
            } else {
                theme::CHIP_BG
            };
            ui.painter()
                .circle_filled(back_rect.center(), 16.0, back_bg);
            let bc = back_rect.center();
            let chev_stroke = Stroke::new(1.8, theme::TEXT_PRIMARY);
            ui.painter()
                .line_segment([pos2(bc.x - 5.0, bc.y - 2.0), pos2(bc.x, bc.y + 3.0)], chev_stroke);
            ui.painter()
                .line_segment([pos2(bc.x, bc.y + 3.0), pos2(bc.x + 5.0, bc.y - 2.0)], chev_stroke);
            if back_resp.on_hover_text("Kembali").clicked() {
                let prev = state.prev_screen;
                state.navigate(prev);
            }
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("SEDANG DIPUTAR")
                        .size(10.0)
                        .color(theme::TEXT_MUTED),
                );
                let pl_title = if !state.active_playlist_title.is_empty() {
                    state.active_playlist_title.as_str()
                } else {
                    "Beranda"
                };
                ui.label(
                    RichText::new(pl_title)
                        .size(13.0)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                render_window_controls(ui, actions);
                ui.add_space(10.0);
                if state.settings.show_metrics {
                    render_metric_pills(ui, state);
                    ui.add_space(8.0);
                }
                if state.listen.role != ListenRole::Off {
                    let count = state.listen.members.len().max(1);
                    let pill_label = match state.listen.role {
                        ListenRole::Host => format!("Host ({count})"),
                        ListenRole::Guest => format!("Listen ({count})"),
                        ListenRole::Off => String::new(),
                    };
                    let pill_resp = Frame::new()
                        .fill(theme::RAM_GREEN_BG)
                        .stroke(Stroke::new(1.0, theme::RAM_GREEN_BORDER))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(9, 4))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(pill_label)
                                    .size(11.0)
                                    .strong()
                                    .color(theme::RAM_GREEN_TEXT),
                            );
                        })
                        .response
                        .interact(Sense::click());
                    if pill_resp
                        .on_hover_text("Buka pengaturan Listen Together")
                        .clicked()
                    {
                        state.navigate(Screen::Settings);
                    }
                    ui.add_space(8.0);
                }
                render_account_avatar(ui, state);
            });
        });
    });

    // Two-column Now Playing body
    Frame::new()
        .inner_margin(Margin::symmetric(48, 24))
        .show(ui, |ui| {
            ui.columns(2, |cols| {
                // Left column: large album art + metadata
                cols[0].vertical_centered(|ui| {
                    ui.add_space(16.0);
                    let (title, artist, album, c1, c2, thumb_url) =
                        if let Some(ref t) = state.player.current_track {
                            (
                                t.title.clone(),
                                t.artist.clone(),
                                t.album.clone(),
                                t.accent_rgb,
                                t.accent_rgb_2,
                                t.thumbnail_url.clone(),
                            )
                        } else {
                            (
                                "Belum ada lagu".into(),
                                "-".into(),
                                "-".into(),
                                [0x33, 0x33, 0x33],
                                [0x11, 0x11, 0x11],
                                None,
                            )
                        };
                    let tex = thumbs.get_or_request(thumb_url.as_deref(), true, actions);
                    let art_size = (ui.available_width() * 0.68).clamp(240.0, 380.0);
                    paint_cover_art(ui, vec2(art_size, art_size), c1, c2, 14, tex);
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new(title)
                            .size(24.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(format!("{artist} • {album}"))
                            .size(14.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                    ui.add_space(10.0);
                    Frame::new()
                        .fill(theme::CHIP_BG)
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(12, 4))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "AUDIO ONLY • {}",
                                    state.settings.audio_quality.badge()
                                ))
                                .size(11.0)
                                .strong()
                                .color(theme::TEXT_SECONDARY),
                            );
                        });
                });

                // Right column: Up Next / Lyrics / Related panel
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(0, 0, 0, 77))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                    ))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::same(20))
                    .show(&mut cols[1], |ui| {
                        ui.set_min_height(ui.available_height() - 16.0);
                        ui.horizontal(|ui| {
                            let tabs = [
                                ("BERIKUTNYA", NowPlayingTab::UpNext),
                                ("LIRIK", NowPlayingTab::Lyrics),
                                ("TERKAIT", NowPlayingTab::Related),
                            ];
                            for (label, tab) in tabs {
                                let active = state.now_playing_tab == tab;
                                let resp = ui.selectable_label(
                                    active,
                                    RichText::new(label).size(12.0).strong().color(if active {
                                        theme::TEXT_PRIMARY
                                    } else {
                                        theme::TEXT_MUTED
                                    }),
                                );
                                if active {
                                    let b = resp.rect;
                                    ui.painter().line_segment(
                                        [
                                            pos2(b.left(), b.bottom() + 4.0),
                                            pos2(b.right(), b.bottom() + 4.0),
                                        ],
                                        Stroke::new(2.0, theme::ACCENT_RED),
                                    );
                                }
                                if resp.clicked() {
                                    state.now_playing_tab = tab;
                                }
                                ui.add_space(20.0);
                            }
                        });
                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(16.0);

                        egui::ScrollArea::vertical().show(ui, |ui| match state.now_playing_tab {
                            NowPlayingTab::Lyrics => {
                                if state.player.lyrics.is_empty() {
                                    ui.label(
                                        RichText::new("Lirik tidak tersedia untuk lagu ini.")
                                            .size(14.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                } else {
                                    if state.player.lyrics_synced {
                                        Frame::new()
                                            .fill(theme::RAM_GREEN_BG)
                                            .stroke(Stroke::new(1.0, theme::RAM_GREEN_BORDER))
                                            .corner_radius(CornerRadius::same(10))
                                            .inner_margin(Margin::symmetric(8, 3))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(
                                                        "● Lirik tersinkron • Klik baris untuk lompat",
                                                    )
                                                    .size(11.0)
                                                    .color(theme::RAM_GREEN_TEXT),
                                                );
                                            });
                                    } else {
                                        ui.label(
                                            RichText::new("Lirik teks biasa (estimasi posisi)")
                                                .size(11.5)
                                                .color(theme::TEXT_MUTED),
                                        );
                                    }
                                    ui.add_space(12.0);

                                    let lines = state.player.lyrics.clone();
                                    let active_idx = state.player.active_lyric_idx;
                                    let mut seek_to: Option<f32> = None;

                                    for (i, line) in lines.iter().enumerate() {
                                        let active = i == active_idx;
                                        let is_clickable = line.time_sec.is_some();
                                        let size = if active {
                                            26.0
                                        } else if i < active_idx {
                                            15.0
                                        } else {
                                            16.0
                                        };
                                        let color = if active {
                                            Color32::WHITE
                                        } else if i < active_idx {
                                            Color32::from_rgba_unmultiplied(255, 255, 255, 90)
                                        } else {
                                            theme::TEXT_SECONDARY
                                        };
                                        let mut rt =
                                            RichText::new(&line.text).size(size).color(color);
                                        if active {
                                            rt = rt.strong();
                                        }

                                        let resp = if active {
                                            let frame_resp = Frame::new()
                                                .fill(Color32::from_rgba_unmultiplied(
                                                    0xFF, 0x00, 0x33, 28,
                                                ))
                                                .corner_radius(CornerRadius::same(10))
                                                .inner_margin(Margin {
                                                    left: 14,
                                                    right: 12,
                                                    top: 8,
                                                    bottom: 8,
                                                })
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.add(egui::Label::new(rt).wrap());
                                                })
                                                .response;
                                            let r = frame_resp.rect;
                                            let bar = Rect::from_min_max(
                                                pos2(r.left() + 3.0, r.top() + 8.0),
                                                pos2(r.left() + 6.0, r.bottom() - 8.0),
                                            );
                                            ui.painter().rect_filled(
                                                bar,
                                                CornerRadius::same(2),
                                                theme::ACCENT_RED,
                                            );
                                            if is_clickable {
                                                frame_resp.interact(Sense::click())
                                            } else {
                                                frame_resp
                                            }
                                        } else if is_clickable {
                                            ui.add(
                                                egui::Label::new(rt)
                                                    .wrap()
                                                    .sense(Sense::click()),
                                            )
                                        } else {
                                            ui.add(egui::Label::new(rt).wrap())
                                        };

                                        if active
                                            && state.player.last_scrolled_lyric_idx != Some(i)
                                        {
                                            resp.scroll_to_me(Some(Align::Center));
                                            state.player.last_scrolled_lyric_idx = Some(i);
                                        }
                                        if is_clickable {
                                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                            if resp.clicked()
                                                && let Some(ts) = line.time_sec
                                            {
                                                seek_to = Some(ts);
                                            }
                                        }
                                        ui.add_space(if active { 14.0 } else { 10.0 });
                                    }

                                    if let Some(ts) = seek_to {
                                        state.player.position_sec = ts;
                                        actions.push(UiAction::Seek(ts));
                                    }
                                }
                            }
                            NowPlayingTab::UpNext | NowPlayingTab::Related => {
                                if state.now_playing_tab == NowPlayingTab::UpNext {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .checkbox(
                                                &mut state.settings.auto_mix,
                                                RichText::new("Auto Mix YT Music")
                                                    .size(12.0)
                                                    .color(theme::TEXT_SECONDARY),
                                            )
                                            .changed()
                                        {
                                            actions.push(UiAction::SettingsChanged);
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if let Some(cur) =
                                                    state.player.current_track.as_ref()
                                                {
                                                    let cur_id = cur.id.clone();
                                                    let radio_btn = egui::Button::new(
                                                        RichText::new("Buat Radio")
                                                            .size(11.5)
                                                            .color(theme::TEXT_PRIMARY),
                                                    )
                                                    .fill(theme::CHIP_BG)
                                                    .corner_radius(CornerRadius::same(12))
                                                    .min_size(vec2(82.0, 24.0));
                                                    if ui.add(radio_btn).clicked() {
                                                        actions.push(UiAction::StartRadio(cur_id));
                                                    }
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(10.0);
                                }
                                let is_up_next = state.now_playing_tab == NowPlayingTab::UpNext;
                                let list = if !is_up_next && !state.related_tracks.is_empty() {
                                    state.related_tracks.clone()
                                } else {
                                    state.player.queue.clone()
                                };
                                let cur_id = state
                                    .player
                                    .current_track
                                    .as_ref()
                                    .map(|t| t.id.clone());
                                let cur_idx = cur_id.as_deref().and_then(|id| {
                                    state.player.queue.iter().position(|t| t.id == id)
                                });
                                let mut picked: Option<Track> = None;
                                for (idx, track) in list.iter().enumerate() {
                                    let is_cur = is_up_next
                                        && cur_id.as_deref() == Some(track.id.as_str());
                                    let is_priority = is_up_next
                                        && cur_idx.is_some_and(|ci| {
                                            idx > ci
                                                && idx <= ci + state.player.priority_queue_count
                                        });
                                    let tex = thumbs.get_or_request(
                                        track.thumbnail_url.as_deref(),
                                        false,
                                        actions,
                                    );
                                    let r = Frame::new()
                                        .fill(if is_cur {
                                            Color32::from_rgba_unmultiplied(255, 255, 255, 16)
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(4, 3))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                paint_cover_art(
                                                    ui,
                                                    vec2(38.0, 38.0),
                                                    track.accent_rgb,
                                                    track.accent_rgb_2,
                                                    4,
                                                    tex,
                                                );
                                                ui.add_space(8.0);
                                                ui.vertical(|ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(&track.title)
                                                                .size(13.0)
                                                                .strong()
                                                                .color(if is_cur {
                                                                    theme::ACCENT_RED_SOFT
                                                                } else {
                                                                    theme::TEXT_PRIMARY
                                                                }),
                                                        );
                                                        if is_priority {
                                                            Frame::new()
                                                                .fill(theme::RAM_GREEN_BG)
                                                                .stroke(Stroke::new(
                                                                    1.0,
                                                                    theme::RAM_GREEN_BORDER,
                                                                ))
                                                                .corner_radius(CornerRadius::same(
                                                                    4,
                                                                ))
                                                                .inner_margin(Margin::symmetric(
                                                                    5, 1,
                                                                ))
                                                                .show(ui, |ui| {
                                                                    ui.label(
                                                                        RichText::new("Berikutnya")
                                                                            .size(9.5)
                                                                            .strong()
                                                                            .color(
                                                                                theme::RAM_GREEN_TEXT,
                                                                            ),
                                                                    );
                                                                });
                                                        }
                                                    });
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} • {}",
                                                            track.artist,
                                                            track.duration_text()
                                                        ))
                                                        .size(11.0)
                                                        .color(theme::TEXT_MUTED),
                                                    );
                                                });
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if is_up_next && !is_cur {
                                                            let rm = egui::Button::new(
                                                                RichText::new("✕")
                                                                    .size(11.0)
                                                                    .color(theme::TEXT_MUTED),
                                                            )
                                                            .fill(Color32::TRANSPARENT)
                                                            .stroke(Stroke::NONE)
                                                            .min_size(vec2(20.0, 20.0));
                                                            if ui
                                                                .add(rm)
                                                                .on_hover_text("Hapus dari antrean")
                                                                .clicked()
                                                            {
                                                                actions.push(
                                                                    UiAction::RemoveFromQueue(idx),
                                                                );
                                                            }
                                                        } else if !is_up_next {
                                                            render_play_next_button(
                                                                ui, track, actions,
                                                            );
                                                        }
                                                    },
                                                );
                                            });
                                        })
                                        .response
                                        .interact(Sense::click());
                                    if !is_up_next {
                                        attach_track_context_menu(&r, track, actions);
                                    }
                                    if r.clicked() {
                                        picked = Some(track.clone());
                                    }
                                    ui.add_space(6.0);
                                }
                                if let Some(t) = picked {
                                    if !is_up_next {
                                        state.player.queue = vec![t.clone()];
                                    }
                                    state.play_track(t.clone());
                                    actions.push(UiAction::PlayTrack(t));
                                }
                            }
                        });
                    });
            });
        });
}

fn render_settings(ui: &mut egui::Ui, state: &mut AppState, actions: &mut Vec<UiAction>) {
    ui.label(
        RichText::new("Pengaturan")
            .size(28.0)
            .strong()
            .color(theme::TEXT_PRIMARY),
    );
    ui.add_space(16.0);

    ui.columns(2, |cols| {
        // Left column: Akun, Kualitas Audio, Cache & Memori
        settings_card(&mut cols[0], "AKUN", |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                let bg = if state.is_authenticated {
                    Color32::from_rgb(0xE8, 0x5D, 0x4A)
                } else {
                    Color32::from_rgb(0x3A, 0x3A, 0x3A)
                };
                ui.painter().circle_filled(rect.center(), 24.0, bg);
                let initial = state
                    .account_name
                    .chars()
                    .next()
                    .unwrap_or('Y')
                    .to_uppercase()
                    .to_string();
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    initial,
                    egui::FontId::proportional(20.0),
                    Color32::WHITE,
                );
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(&state.account_name)
                            .size(15.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    let status = if state.is_authenticated {
                        format!("{} • Tersambung", state.account_email)
                    } else {
                        "Mode Tamu • Pencarian & pemutaran tetap aktif".to_string()
                    };
                    ui.label(RichText::new(status).size(12.0).color(theme::TEXT_MUTED));
                });
            });
            ui.add_space(10.0);
            ui.label(
                RichText::new("Cookie YouTube Music (opsional untuk Koleksi & Playlist):")
                    .size(11.5)
                    .color(theme::TEXT_SECONDARY),
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("cookie_input_scroll")
                .max_height(84.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut state.cookie_input)
                            .desired_rows(3)
                            .hint_text(
                                "Tempel (Ctrl+V) header Cookie atau isi cookies.txt dari music.youtube.com...",
                            )
                            .desired_width(ui.available_width()),
                    );
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Simpan Cookie / Masuk").clicked()
                    && !state.cookie_input.trim().is_empty()
                {
                    let cookie = state.cookie_input.trim().to_owned();
                    state.cookie_input.clear();
                    actions.push(UiAction::SaveCookie(cookie));
                }
                if !state.cookie_input.is_empty() && ui.button("Bersihkan").clicked() {
                    state.cookie_input.clear();
                }
                if state.is_authenticated && ui.button("Keluar").clicked() {
                    actions.push(UiAction::Logout);
                }
            });
        });

        cols[0].add_space(14.0);

        settings_card(&mut cols[0], "KUALITAS AUDIO", |ui| {
            ui.horizontal(|ui| {
                for q in [AudioQuality::Low, AudioQuality::Normal, AudioQuality::High] {
                    let active = state.settings.audio_quality == q;
                    let btn = egui::Button::new(RichText::new(q.label()).size(12.0).color(
                        if active {
                            theme::BG_MAIN
                        } else {
                            theme::TEXT_PRIMARY
                        },
                    ))
                    .fill(if active { Color32::WHITE } else { theme::CHIP_BG })
                    .corner_radius(CornerRadius::same(8))
                    .min_size(vec2(120.0, 32.0));
                    if ui.add(btn).clicked() {
                        state.settings.audio_quality = q;
                        actions.push(UiAction::SetQuality(q));
                    }
                }
            });
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Estimasi ±3,5 MB per lagu. Tinggi (256k) butuh YouTube Music Premium.",
                )
                .size(11.0)
                .color(theme::TEXT_MUTED),
            );
        });

        cols[0].add_space(14.0);

        settings_card(&mut cols[0], "CACHE & MEMORI", |ui| {
            ui.horizontal(|ui| {
                ui.label("Cache thumbnail");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{:.1} MB / {:.0} MB",
                            state.settings.cache_used_mb, state.settings.cache_limit_mb
                        ))
                        .color(theme::TEXT_MUTED),
                    );
                });
            });
            let frac =
                (state.settings.cache_used_mb / state.settings.cache_limit_mb).clamp(0.0, 1.0);
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(theme::ACCENT_RED)
                    .desired_height(4.0),
            );
            ui.add_space(8.0);
            if ui.button("Bersihkan cache").clicked() {
                actions.push(UiAction::ClearCache);
            }
        });

        // Right column: Integrasi & Pemutaran/Tray
        settings_card(&mut cols[1], "INTEGRASI", |ui| {
            if ui
                .checkbox(
                    &mut state.settings.discord_rpc,
                    RichText::new("Discord Rich Presence").size(14.0).strong(),
                )
                .changed()
            {
                actions.push(UiAction::SetDiscordRpc(state.settings.discord_rpc));
            }
            ui.label(
                RichText::new("Tampilkan lagu yang sedang diputar di profil Discord")
                    .size(12.0)
                    .color(theme::TEXT_MUTED),
            );
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);
            ui.label(RichText::new("Listen Together").size(14.0).strong());
            ui.add_space(4.0);

            match state.listen.role {
                ListenRole::Off => {
                    ui.horizontal(|ui| {
                        for (label, mode) in [
                            ("Online (Relay)", ListenMode::Online),
                            ("LAN (TCP)", ListenMode::Lan),
                        ] {
                            let active = state.listen.mode == mode;
                            let btn = egui::Button::new(RichText::new(label).size(12.0).color(
                                if active {
                                    theme::BG_MAIN
                                } else {
                                    theme::TEXT_SECONDARY
                                },
                            ))
                            .fill(if active {
                                Color32::WHITE
                            } else {
                                theme::CHIP_BG
                            })
                            .corner_radius(CornerRadius::same(12))
                            .min_size(vec2(96.0, 26.0));
                            if ui.add(btn).clicked() {
                                state.listen.mode = mode;
                                state.listen.status_msg = None;
                            }
                        }
                    });
                    ui.add_space(10.0);

                    if state.listen.mode == ListenMode::Online {
                        let relay_edit = egui::TextEdit::singleline(&mut state.listen.relay_url)
                            .hint_text("https://ytm-rust-relay.<akun>.workers.dev")
                            .desired_width(ui.available_width());
                        if ui.add(relay_edit).changed() {
                            actions.push(UiAction::ListenRelayUrlChanged(
                                state.listen.relay_url.clone(),
                            ));
                        }
                        ui.add_space(8.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Buat Room Online")
                                        .size(12.5)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(theme::ACCENT_RED)
                                .corner_radius(CornerRadius::same(8)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ListenRelayHostStart);
                        }
                        ui.add_space(8.0);
                        let mut submit_join = false;
                        ui.horizontal(|ui| {
                            let edit = egui::TextEdit::singleline(&mut state.listen.join_input)
                                .hint_text("Kode room 6 huruf (mis. K7M9XP)")
                                .desired_width((ui.available_width() - 80.0).max(120.0));
                            let resp = ui.add(edit);
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit_join = true;
                            }
                            if ui.button("Gabung").clicked() {
                                submit_join = true;
                            }
                        });
                        if submit_join {
                            let raw = state.listen.join_input.trim().to_string();
                            if !raw.is_empty() {
                                actions.push(UiAction::ListenRelayJoin(raw));
                            }
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Bisa dipakai lintas Wi-Fi/kota (HTTPS, tanpa VPN & tanpa buka port). Deploy gratis 1x lewat folder relay/ di repo.",
                            )
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                        );
                    } else {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Buat Room (Host)")
                                        .size(12.5)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(theme::ACCENT_RED)
                                .corner_radius(CornerRadius::same(8)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ListenHostStart);
                        }
                        ui.add_space(8.0);
                        let mut submit_join = false;
                        ui.horizontal(|ui| {
                            let edit = egui::TextEdit::singleline(&mut state.listen.join_input)
                                .hint_text("IP:38471#KODE (LAN / Tailscale)")
                                .desired_width((ui.available_width() - 80.0).max(120.0));
                            let resp = ui.add(edit);
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit_join = true;
                            }
                            if ui.button("Gabung").clicked() {
                                submit_join = true;
                            }
                        });
                        if submit_join {
                            let raw = state.listen.join_input.trim().to_string();
                            if !raw.is_empty() {
                                actions.push(UiAction::ListenJoin(raw));
                            }
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Sinkronisasi lagu langsung via TCP (LAN Wi-Fi atau Tailscale, tanpa server cloud).",
                            )
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                        );
                    }
                }
                ListenRole::Host => {
                    ui.horizontal(|ui| {
                        Frame::new()
                            .fill(theme::RAM_GREEN_BG)
                            .stroke(Stroke::new(1.0, theme::RAM_GREEN_BORDER))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Host Aktif")
                                        .size(11.0)
                                        .strong()
                                        .color(theme::RAM_GREEN_TEXT),
                                );
                            });
                        ui.label(
                            RichText::new(format!("Kode: {}", state.listen.room_code))
                                .size(12.0)
                                .strong(),
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&state.listen.invite_text)
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                        if ui.button("Salin Undangan").clicked() {
                            ui.ctx().copy_text(state.listen.invite_text.clone());
                            state.listen.status_msg = Some("Undangan disalin ke clipboard.".into());
                        }
                    });
                    ui.add_space(6.0);
                    let members_label = if state.listen.members.is_empty() {
                        "1 pendengar".to_string()
                    } else {
                        state.listen.members.join(", ")
                    };
                    ui.label(
                        RichText::new(format!("Anggota: {members_label}"))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(8.0);
                    if ui.button("Tutup Room").clicked() {
                        actions.push(UiAction::ListenLeave);
                    }
                }
                ListenRole::Guest => {
                    ui.horizontal(|ui| {
                        Frame::new()
                            .fill(theme::RAM_GREEN_BG)
                            .stroke(Stroke::new(1.0, theme::RAM_GREEN_BORDER))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Terhubung")
                                        .size(11.0)
                                        .strong()
                                        .color(theme::RAM_GREEN_TEXT),
                                );
                            });
                        ui.label(
                            RichText::new(format!("Kode: {}", state.listen.room_code))
                                .size(12.0)
                                .strong(),
                        );
                    });
                    ui.add_space(6.0);
                    let members_label = if state.listen.members.is_empty() {
                        "-".to_string()
                    } else {
                        state.listen.members.join(", ")
                    };
                    ui.label(
                        RichText::new(format!("Anggota: {members_label}"))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(8.0);
                    if ui.button("Keluar Room").clicked() {
                        actions.push(UiAction::ListenLeave);
                    }
                }
            }

            if let Some(ref msg) = state.listen.status_msg {
                ui.add_space(6.0);
                ui.label(RichText::new(msg).size(11.0).color(theme::TEXT_MUTED));
            }
        });

        cols[1].add_space(14.0);

        settings_card(&mut cols[1], "PEMUTARAN & TRAY", |ui| {
            let mut changed = false;
            changed |= ui
                .checkbox(&mut state.settings.close_to_tray, "Tutup ke system tray")
                .changed();
            ui.add_space(6.0);
            changed |= ui
                .checkbox(
                    &mut state.settings.resume_last_track,
                    "Lanjutkan lagu terakhir saat dibuka",
                )
                .changed();
            ui.add_space(6.0);
            changed |= ui
                .checkbox(
                    &mut state.settings.auto_mix,
                    "Auto Mix (putar lagu serupa otomatis)",
                )
                .changed();
            ui.add_space(6.0);
            changed |= ui
                .checkbox(&mut state.settings.normalize_volume, "Normalisasi volume")
                .changed();
            ui.add_space(6.0);
            changed |= ui
                .checkbox(
                    &mut state.settings.show_metrics,
                    "Tampilkan indikator RAM & data sesi",
                )
                .changed();
            if changed {
                actions.push(UiAction::SettingsChanged);
            }
        });
    });
}

fn settings_card(ui: &mut egui::Ui, heading: &str, body: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(heading)
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            ui.add_space(10.0);
            body(ui);
        });
}

fn render_player_bar(
    ui: &mut egui::Ui,
    state: &mut AppState,
    thumbs: &mut ThumbTextureCache,
    actions: &mut Vec<UiAction>,
) {
    let rect = ui.max_rect();
    let total_sec = state
        .player
        .current_track
        .as_ref()
        .map(|t| t.duration_sec.max(1) as f32)
        .unwrap_or(1.0);
    let progress = (state.player.position_sec / total_sec).clamp(0.0, 1.0);

    // Top-edge progress bar (clickable to seek)
    let bar_rect = Rect::from_min_size(rect.min, vec2(rect.width(), 4.0));
    let bar_resp = ui.interact(
        bar_rect,
        Id::unique("player_seek_bar"),
        Sense::click_and_drag(),
    );
    if (bar_resp.clicked() || bar_resp.dragged())
        && let Some(pos) = bar_resp.interact_pointer_pos()
    {
        let frac = ((pos.x - bar_rect.left()) / bar_rect.width()).clamp(0.0, 1.0);
        let new_sec = frac * total_sec;
        state.player.position_sec = new_sec;
        actions.push(UiAction::Seek(new_sec));
    }

    let p = ui.painter();
    p.rect_filled(bar_rect, 0.0, Color32::from_rgba_unmultiplied(255, 255, 255, 38));
    let fill_w = bar_rect.width() * progress;
    p.rect_filled(
        Rect::from_min_size(bar_rect.min, vec2(fill_w, 4.0)),
        0.0,
        theme::ACCENT_RED,
    );
    p.circle_filled(
        pos2(bar_rect.left() + fill_w, bar_rect.center().y),
        5.0,
        theme::ACCENT_RED,
    );

    let content_rect = Rect::from_min_max(
        pos2(rect.left() + 18.0, rect.top() + 8.0),
        pos2(rect.right() - 18.0, rect.bottom() - 4.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
        ui.horizontal_centered(|ui| {
            // Left: playback controls (crisp vector icons, zero missing glyphs)
            let (prev_rect, prev_resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
            if prev_resp.hovered() {
                ui.painter()
                    .circle_filled(prev_rect.center(), 15.0, theme::BG_HOVER);
            }
            let pc = prev_rect.center();
            ui.painter().rect_filled(
                Rect::from_center_size(pos2(pc.x - 4.5, pc.y), vec2(2.0, 10.0)),
                0.0,
                theme::TEXT_PRIMARY,
            );
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    pos2(pc.x - 3.0, pc.y),
                    pos2(pc.x + 5.0, pc.y - 5.5),
                    pos2(pc.x + 5.0, pc.y + 5.5),
                ],
                theme::TEXT_PRIMARY,
                Stroke::NONE,
            ));
            if prev_resp.on_hover_text("Sebelumnya").clicked() {
                actions.push(UiAction::PrevTrack);
            }

            let (play_rect, play_resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
            let play_bg = if play_resp.hovered() {
                Color32::from_rgb(0xE8, 0xE8, 0xE8)
            } else {
                Color32::WHITE
            };
            ui.painter()
                .circle_filled(play_rect.center(), 18.0, play_bg);
            let plc = play_rect.center();
            if state.player.is_playing {
                ui.painter().rect_filled(
                    Rect::from_center_size(pos2(plc.x - 3.5, plc.y), vec2(3.2, 12.0)),
                    1.0,
                    theme::BG_MAIN,
                );
                ui.painter().rect_filled(
                    Rect::from_center_size(pos2(plc.x + 3.5, plc.y), vec2(3.2, 12.0)),
                    1.0,
                    theme::BG_MAIN,
                );
            } else {
                ui.painter().add(egui::Shape::convex_polygon(
                    vec![
                        pos2(plc.x - 4.0, plc.y - 6.0),
                        pos2(plc.x - 4.0, plc.y + 6.0),
                        pos2(plc.x + 6.0, plc.y),
                    ],
                    theme::BG_MAIN,
                    Stroke::NONE,
                ));
            }
            if play_resp
                .on_hover_text(if state.player.is_playing {
                    "Jeda"
                } else {
                    "Putar"
                })
                .clicked()
            {
                actions.push(UiAction::TogglePlayPause);
            }

            let (next_rect, next_resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
            if next_resp.hovered() {
                ui.painter()
                    .circle_filled(next_rect.center(), 15.0, theme::BG_HOVER);
            }
            let nc = next_rect.center();
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    pos2(nc.x + 3.0, nc.y),
                    pos2(nc.x - 5.0, nc.y - 5.5),
                    pos2(nc.x - 5.0, nc.y + 5.5),
                ],
                theme::TEXT_PRIMARY,
                Stroke::NONE,
            ));
            ui.painter().rect_filled(
                Rect::from_center_size(pos2(nc.x + 4.5, nc.y), vec2(2.0, 10.0)),
                0.0,
                theme::TEXT_PRIMARY,
            );
            if next_resp.on_hover_text("Berikutnya").clicked() {
                actions.push(UiAction::NextTrack);
            }

            ui.add_space(10.0);
            ui.label(
                RichText::new(format!(
                    "{} / {}",
                    format_time(state.player.position_sec as u32),
                    format_time(total_sec as u32)
                ))
                .size(12.0)
                .color(theme::TEXT_MUTED),
            );

            ui.add_space(40.0);

            // Center: current track info
            if let Some(track) = state.player.current_track.clone() {
                let tex = thumbs.get_or_request(track.thumbnail_url.as_deref(), false, actions);
                paint_cover_art(
                    ui,
                    vec2(44.0, 44.0),
                    track.accent_rgb,
                    track.accent_rgb_2,
                    4,
                    tex,
                );
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(&track.title)
                            .size(14.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(format!("{} • Audio Only", track.artist))
                            .size(12.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                });
            }

            // Right: codec badge, volume, expand Now Playing
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let expand_glyph = if state.screen == Screen::NowPlaying {
                    "▼"
                } else {
                    "▲"
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(expand_glyph).size(13.0))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                    )
                    .on_hover_text("Now Playing")
                    .clicked()
                {
                    if state.screen == Screen::NowPlaying {
                        let prev = state.prev_screen;
                        state.navigate(prev);
                    } else {
                        state.navigate(Screen::NowPlaying);
                    }
                }

                ui.add_space(8.0);
                let vol_resp = ui.add(
                    egui::Slider::new(&mut state.player.volume, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if vol_resp.changed() {
                    actions.push(UiAction::SetVolume(state.player.volume));
                }
                if vol_resp.drag_stopped() || vol_resp.lost_focus() {
                    actions.push(UiAction::SettingsChanged);
                }
                ui.add_space(10.0);

                Frame::new()
                    .fill(theme::CHIP_BG)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(7, 3))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(state.settings.audio_quality.badge())
                                .size(10.0)
                                .strong()
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
            });
        });
    });
}

fn paint_cover_art(
    ui: &mut egui::Ui,
    size: Vec2,
    top_rgb: [u8; 3],
    bot_rgb: [u8; 3],
    radius: u8,
    texture_id: Option<TextureId>,
) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if let Some(tex_id) = texture_id {
        egui::Image::from_texture(egui::load::SizedTexture::new(tex_id, size))
            .corner_radius(CornerRadius::same(radius))
            .paint_at(ui, rect);
    } else {
        let c1 = Color32::from_rgb(top_rgb[0], top_rgb[1], top_rgb[2]);
        let c2 = Color32::from_rgb(bot_rgb[0], bot_rgb[1], bot_rgb[2]);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius), c1);
        let lower = Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max);
        ui.painter().rect_filled(
            lower,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: radius,
                se: radius,
            },
            c2,
        );
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
        StrokeKind::Inside,
    );
}

fn paint_vertical_gradient(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}
