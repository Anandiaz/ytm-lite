//! Lightweight thumbnail HTTP loader, RGBA downscaler, and bounded LRU cache.
//!
//! Keeps memory usage strictly bounded (default max 150 decoded thumbnails)
//! and tracks downloaded bytes into the shared session byte counter.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use image::imageops::FilterType;

/// Target display size tier for thumbnails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThumbSize {
    /// List rows, sidebar items, and home carousel cards (max 160x160).
    Small,
    /// Full-screen Now Playing cover art (max 360x360).
    Large,
}

impl ThumbSize {
    /// Maximum width/height in pixels for this tier.
    pub const fn max_dim(self) -> u32 {
        match self {
            Self::Small => 120,
            Self::Large => 300,
        }
    }

    const fn key_suffix(self) -> &'static str {
        match self {
            Self::Small => "sm",
            Self::Large => "lg",
        }
    }
}

/// Decoded RGBA thumbnail ready to upload as an `egui::ColorImage` / texture.
#[derive(Debug, Clone)]
pub struct DecodedThumb {
    #[allow(dead_code)]
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Approximate dominant color sampled from the image (useful for Now Playing gradients).
    pub dominant_rgb: [u8; 3],
}

impl DecodedThumb {
    /// Approximate heap memory used by the RGBA pixel buffer.
    #[allow(dead_code)]
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Build a canonical cache key for a `(url, size)` pair.
pub fn cache_key(url: &str, size: ThumbSize) -> String {
    format!("{}#{}", url, size.key_suffix())
}

/// Bounded LRU cache for decoded thumbnails.
pub struct ThumbCache {
    capacity: usize,
    entries: HashMap<String, DecodedThumb>,
    order: VecDeque<String>,
}

impl ThumbCache {
    /// Default upper bound on cached decoded RGBA buffers (UI keeps its own GPU texture LRU).
    pub const DEFAULT_CAPACITY: usize = 16;

    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: HashMap::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
        }
    }

    pub fn with_default_capacity() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }

    #[allow(dead_code)]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[allow(dead_code)]
    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Look up a cached thumbnail and mark it as most-recently-used.
    pub fn get(&mut self, key: &str) -> Option<&DecodedThumb> {
        if self.entries.contains_key(key) {
            self.touch(key);
            self.entries.get(key)
        } else {
            None
        }
    }

    /// Insert a decoded thumbnail. Returns the evicted cache key if the cache was at capacity.
    pub fn insert(&mut self, key: String, thumb: DecodedThumb) -> Option<String> {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), thumb);
            self.touch(&key);
            return None;
        }

        let mut evicted = None;
        if self.entries.len() >= self.capacity {
            while let Some(oldest) = self.order.pop_front() {
                if self.entries.remove(&oldest).is_some() {
                    evicted = Some(oldest);
                    break;
                }
            }
        }

        self.order.push_back(key.clone());
        self.entries.insert(key, thumb);
        evicted
    }

    /// Clear all cached thumbnails.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    /// Approximate total pixel buffer bytes currently held in the cache.
    #[allow(dead_code)]
    pub fn approx_bytes(&self) -> usize {
        self.entries.values().map(DecodedThumb::byte_len).sum()
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_owned());
    }
}

/// Rewrite Google/YouTube Music image URLs (`lh3.googleusercontent.com`, `yt3.ggpht.com`)
/// to request a right-sized image from the CDN before downloading.
pub fn optimize_thumbnail_url(url: &str, size: ThumbSize) -> String {
    let dim = size.max_dim();
    let is_google_cdn =
        url.contains("lh3.googleusercontent.com") || url.contains("yt3.ggpht.com");
    if is_google_cdn
        && let Some(eq_idx) = url.rfind('=')
    {
        let suffix = &url[eq_idx + 1..];
        if suffix.starts_with('w') || suffix.starts_with('s') {
            return format!("{}=w{dim}-h{dim}-l90-rj", &url[..eq_idx]);
        }
    }
    url.to_owned()
}

/// Decode JPEG/WebP/PNG bytes and downscale to fit within `size.max_dim()`.
pub fn decode_and_downscale(
    url: String,
    bytes: &[u8],
    size: ThumbSize,
) -> Result<DecodedThumb, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("image decode error: {e}"))?;
    let max_dim = size.max_dim();
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        img
    };

    let rgba_img = resized.to_rgba8();
    let width = rgba_img.width();
    let height = rgba_img.height();
    let rgba = rgba_img.into_raw();
    let dominant_rgb = extract_dominant_rgb(&rgba);

    Ok(DecodedThumb {
        url,
        width,
        height,
        rgba,
        dominant_rgb,
    })
}

/// Fetch a thumbnail over HTTP, update `session_bytes`, decode, and downscale.
pub async fn fetch_thumbnail(
    http: &reqwest::Client,
    url: &str,
    size: ThumbSize,
    session_bytes: Option<&Arc<AtomicU64>>,
) -> Result<DecodedThumb, String> {
    let fetch_url = optimize_thumbnail_url(url, size);
    let resp = http
        .get(&fetch_url)
        .send()
        .await
        .map_err(|e| format!("thumb request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("thumb HTTP {}", resp.status()));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("thumb body read failed: {e}"))?;

    if let Some(counter) = session_bytes {
        counter.fetch_add(bytes.len() as u64, Ordering::Relaxed);
    }

    decode_and_downscale(url.to_owned(), &bytes, size)
}

/// Compute a pleasant average/dominant RGB color from RGBA pixels (ignoring near-black/near-white).
fn extract_dominant_rgb(rgba: &[u8]) -> [u8; 3] {
    let mut r_sum: u64 = 0;
    let mut g_sum: u64 = 0;
    let mut b_sum: u64 = 0;
    let mut count: u64 = 0;

    // Stride by 4 pixels to keep sampling fast even for 360x360 images.
    for chunk in rgba.as_chunks::<16>().0 {
        let r = chunk[0];
        let g = chunk[1];
        let b = chunk[2];
        let a = chunk[3];
        if a < 128 {
            continue;
        }
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c < 25 || min_c > 235 {
            continue;
        }
        r_sum += u64::from(r);
        g_sum += u64::from(g);
        b_sum += u64::from(b);
        count += 1;
    }

    if count == 0 {
        // Fallback average over all opaque pixels.
        for chunk in rgba.as_chunks::<16>().0 {
            if chunk[3] >= 128 {
                r_sum += u64::from(chunk[0]);
                g_sum += u64::from(chunk[1]);
                b_sum += u64::from(chunk[2]);
                count += 1;
            }
        }
    }

    match (
        r_sum.checked_div(count),
        g_sum.checked_div(count),
        b_sum.checked_div(count),
    ) {
        (Some(r), Some(g), Some(b)) => [r as u8, g as u8, b as u8],
        _ => [0xE1, 0x1D, 0x48],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn dummy_thumb(id: usize) -> DecodedThumb {
        DecodedThumb {
            url: format!("https://example.com/{id}.jpg"),
            width: 4,
            height: 4,
            rgba: vec![255; 4 * 4 * 4],
            dominant_rgb: [100, 120, 140],
        }
    }

    #[test]
    fn lru_evicts_oldest_at_capacity() {
        let mut cache = ThumbCache::new(3);
        assert_eq!(cache.insert("a".into(), dummy_thumb(1)), None);
        assert_eq!(cache.insert("b".into(), dummy_thumb(2)), None);
        assert_eq!(cache.insert("c".into(), dummy_thumb(3)), None);
        assert_eq!(cache.len(), 3);

        // Touch "a" so "b" becomes the least-recently-used entry.
        assert!(cache.get("a").is_some());

        let evicted = cache.insert("d".into(), dummy_thumb(4));
        assert_eq!(evicted.as_deref(), Some("b"));
        assert_eq!(cache.len(), 3);
        assert!(cache.contains("a"));
        assert!(!cache.contains("b"));
        assert!(cache.contains("c"));
        assert!(cache.contains("d"));
    }

    #[test]
    fn default_capacity_is_bounded_at_16() {
        let mut cache = ThumbCache::with_default_capacity();
        assert_eq!(cache.capacity(), 16);

        for i in 0..40 {
            let key = format!("k{i}");
            let evicted = cache.insert(key, dummy_thumb(i));
            if i < 16 {
                assert!(evicted.is_none());
            } else {
                assert_eq!(evicted, Some(format!("k{}", i - 16)));
            }
        }

        assert_eq!(cache.len(), 16);
        assert!(!cache.contains("k0"));
        assert!(!cache.contains("k23"));
        assert!(cache.contains("k24"));
        assert!(cache.contains("k39"));
    }

    #[test]
    fn decode_and_downscale_respects_size_tier() {
        let img = RgbaImage::from_pixel(400, 300, Rgba([220, 40, 90, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        let bytes = buf.into_inner();

        let small = decode_and_downscale("u".into(), &bytes, ThumbSize::Small).unwrap();
        assert!(small.width <= 120 && small.height <= 120);
        assert_eq!(small.rgba.len(), (small.width * small.height * 4) as usize);
        assert_eq!(small.dominant_rgb, [220, 40, 90]);

        let large = decode_and_downscale("u".into(), &bytes, ThumbSize::Large).unwrap();
        assert!(large.width <= 300 && large.height <= 300);
        assert_eq!(large.rgba.len(), (large.width * large.height * 4) as usize);
    }

    #[test]
    fn optimize_thumbnail_url_rewrites_google_cdn() {
        let src = "https://lh3.googleusercontent.com/abc123=w544-h544-l90-rj";
        assert_eq!(
            optimize_thumbnail_url(src, ThumbSize::Small),
            "https://lh3.googleusercontent.com/abc123=w120-h120-l90-rj"
        );
        assert_eq!(
            optimize_thumbnail_url(src, ThumbSize::Large),
            "https://lh3.googleusercontent.com/abc123=w300-h300-l90-rj"
        );

        let other = "https://i.ytimg.com/vi/pgXpM4l_MwI/hqdefault.jpg";
        assert_eq!(optimize_thumbnail_url(other, ThumbSize::Small), other);
    }
}
