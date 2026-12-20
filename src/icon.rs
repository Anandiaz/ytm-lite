const ICON_SIZE: u32 = 32;
const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon-32.rgba");

pub fn window_icon() -> Option<tao::window::Icon> {
    tao::window::Icon::from_rgba(ICON_32_RGBA.to_vec(), ICON_SIZE, ICON_SIZE).ok()
}

pub fn tray_icon() -> Result<tray_icon::Icon, String> {
    tray_icon::Icon::from_rgba(ICON_32_RGBA.to_vec(), ICON_SIZE, ICON_SIZE)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_has_expected_dimensions_and_transparency() {
        assert_eq!(ICON_32_RGBA.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        // Corner (0,0) must be transparent.
        assert_eq!(ICON_32_RGBA[3], 0);
        // Center (16,16) is inside the transparent play cutout.
        let center_idx = (((ICON_SIZE / 2) * ICON_SIZE + (ICON_SIZE / 2)) * 4) as usize;
        assert_eq!(ICON_32_RGBA[center_idx + 3], 0);
        // Top gear tooth (16,4) must be opaque red-orange.
        let tooth_idx = ((4 * ICON_SIZE + 16) * 4) as usize;
        assert!(ICON_32_RGBA[tooth_idx + 3] > 200);
        assert!(ICON_32_RGBA[tooth_idx] > ICON_32_RGBA[tooth_idx + 1]);
    }
}
