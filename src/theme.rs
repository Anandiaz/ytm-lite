use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

// Design tokens matching PLAN.md & FigCraft mockups
pub const BG_MAIN: Color32 = Color32::from_rgb(0x03, 0x03, 0x03);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
pub const BG_PLAYER: Color32 = Color32::from_rgb(0x12, 0x12, 0x12);
pub const BG_CARD: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x1F, 0x1F, 0x1F);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x24, 0x24, 0x24);
pub const CHIP_BG: Color32 = Color32::from_rgb(0x22, 0x22, 0x22);
pub const TEXT_PRIMARY: Color32 = Color32::WHITE;
pub const TEXT_SECONDARY: Color32 = Color32::from_rgba_premultiplied(178, 178, 178, 178);
pub const TEXT_MUTED: Color32 = Color32::from_rgba_premultiplied(120, 120, 120, 120);
pub const ACCENT_RED: Color32 = Color32::from_rgb(0xFF, 0x00, 0x33);
pub const ACCENT_RED_SOFT: Color32 = Color32::from_rgb(0xFF, 0x4D, 0x6D);
pub const RAM_GREEN_TEXT: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
pub const RAM_GREEN_BG: Color32 = Color32::from_rgb(0x10, 0x2B, 0x1B);
pub const RAM_GREEN_BORDER: Color32 = Color32::from_rgba_premultiplied(12, 69, 33, 90);

pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_MAIN;
    visuals.window_fill = BG_CARD;
    visuals.faint_bg_color = BG_CARD;
    visuals.extreme_bg_color = Color32::from_rgb(0x16, 0x16, 0x16);
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x1A, 0x1A, 0x1A);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3A, 0x3A, 0x3A));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = Color32::from_rgb(0x2A, 0x2A, 0x2A);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0xFF, 0x00, 0x33, 64);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_RED);

    ctx.set_visuals(visuals);
}

/// Lazily loads a Windows system CJK fallback font only when CJK characters are needed,
/// avoiding tens of MB of embedded font data at idle startup.
pub fn try_load_windows_cjk_font(ctx: &egui::Context) -> bool {
    let candidates = [
        r"C:\Windows\Fonts\meiryo.ttc",
        r"C:\Windows\Fonts\YuGothM.ttc",
        r"C:\Windows\Fonts\msyh.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "sys_cjk".to_owned(),
                egui::FontData::from_owned(bytes).into(),
            );
            if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                family.push("sys_cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            return true;
        }
    }
    false
}
