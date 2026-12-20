/// Generates an anti-aliased YouTube Music-style RGBA icon (4x4 supersampled):
/// red circle (`#FF0033`), crisp white inner ring, and white play triangle.
pub fn build_rgba_icon(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let cx = s * 0.5;
    let cy = s * 0.5;

    let outer_r = s * 0.46;
    let ring_r = s * 0.276;
    let ring_half = (s * 0.0225).max(0.5);
    let tri_h = ring_r * 0.92;
    let tri_w = tri_h * 0.86;
    let tri_x = cx - tri_w * 0.38;

    const SUB: u32 = 4;
    let inv_sub = 1.0 / (SUB as f32);
    let inv_samples = 1.0 / ((SUB * SUB) as f32);

    for y in 0..size {
        for x in 0..size {
            let mut r_acc = 0.0_f32;
            let mut g_acc = 0.0_f32;
            let mut b_acc = 0.0_f32;
            let mut a_acc = 0.0_f32;

            for sy in 0..SUB {
                let py = y as f32 + (sy as f32 + 0.5) * inv_sub;
                let dy = py - cy;
                for sx in 0..SUB {
                    let px = x as f32 + (sx as f32 + 0.5) * inv_sub;
                    let dx = px - cx;
                    let dist = (dx * dx + dy * dy).sqrt();

                    if dist <= outer_r {
                        let on_ring = (dist - ring_r).abs() <= ring_half;
                        let rel_x = px - tri_x;
                        let in_play = (0.0..=tri_w).contains(&rel_x)
                            && dy.abs() <= (tri_h * 0.5) * (1.0 - rel_x / tri_w);

                        if on_ring || in_play {
                            r_acc += 255.0;
                            g_acc += 255.0;
                            b_acc += 255.0;
                        } else {
                            // #FF0033
                            r_acc += 255.0;
                            b_acc += 51.0;
                        }
                        a_acc += 255.0;
                    }
                }
            }

            let idx = ((y * size + x) * 4) as usize;
            if a_acc > 0.0 {
                let w = a_acc * inv_samples;
                rgba[idx] = (r_acc / a_acc * 255.0).round() as u8;
                rgba[idx + 1] = (g_acc / a_acc * 255.0).round() as u8;
                rgba[idx + 2] = (b_acc / a_acc * 255.0).round() as u8;
                rgba[idx + 3] = w.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    rgba
}

pub fn window_icon() -> Option<tao::window::Icon> {
    const SIZE: u32 = 32;
    tao::window::Icon::from_rgba(build_rgba_icon(SIZE), SIZE, SIZE).ok()
}

pub fn tray_icon() -> Result<tray_icon::Icon, String> {
    const SIZE: u32 = 32;
    tray_icon::Icon::from_rgba(build_rgba_icon(SIZE), SIZE, SIZE).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_dimensions_and_transparency() {
        const SIZE: u32 = 32;
        let data = build_rgba_icon(SIZE);
        assert_eq!(data.len(), (SIZE * SIZE * 4) as usize);
        // Corners must be transparent.
        assert_eq!(data[3], 0);
        assert_eq!(data[((SIZE - 1) * 4 + 3) as usize], 0);
        // Center pixel must be opaque white (inside the play triangle).
        let center_idx = (((SIZE / 2) * SIZE + (SIZE / 2)) * 4) as usize;
        assert_eq!(data[center_idx], 255);
        assert_eq!(data[center_idx + 1], 255);
        assert_eq!(data[center_idx + 2], 255);
        assert_eq!(data[center_idx + 3], 255);
    }
}
