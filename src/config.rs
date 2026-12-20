use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_WIDTH: u32 = 1100;
pub const DEFAULT_HEIGHT: u32 = 750;
const MIN_WIDTH: u32 = 400;
const MIN_HEIGHT: u32 = 300;
const MAX_DIMENSION: u32 = 10000;
const MIN_VALID_POS: i32 = -10000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowConfig {
    pub width: u32,
    pub height: u32,
    pub x: Option<i32>,
    pub y: Option<i32>,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            x: None,
            y: None,
        }
    }
}

impl WindowConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("ytm-lite").join("window.cfg")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::config_path())
    }

    pub fn save(&self) {
        let _ = self.save_to(&Self::config_path());
    }

    pub fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(content) => Self::parse(&content),
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.serialize())
    }

    pub fn parse(content: &str) -> Self {
        let mut cfg = Self::default();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, value)) = trimmed.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "width" => {
                    if let Ok(w) = value.parse::<u32>() {
                        cfg.width = w.clamp(MIN_WIDTH, MAX_DIMENSION);
                    }
                }
                "height" => {
                    if let Ok(h) = value.parse::<u32>() {
                        cfg.height = h.clamp(MIN_HEIGHT, MAX_DIMENSION);
                    }
                }
                "x" => {
                    if let Ok(x) = value.parse::<i32>()
                        && x > MIN_VALID_POS
                    {
                        cfg.x = Some(x);
                    }
                }
                "y" => {
                    if let Ok(y) = value.parse::<i32>()
                        && y > MIN_VALID_POS
                    {
                        cfg.y = Some(y);
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn serialize(&self) -> String {
        let mut out = format!("width={}\nheight={}\n", self.width, self.height);
        if let Some(x) = self.x
            && x > MIN_VALID_POS
        {
            out.push_str(&format!("x={x}\n"));
        }
        if let Some(y) = self.y
            && y > MIN_VALID_POS
        {
            out.push_str(&format!("y={y}\n"));
        }
        out
    }

    pub fn update_size(&mut self, width: u32, height: u32) {
        if width >= MIN_WIDTH && height >= MIN_HEIGHT {
            self.width = width.min(MAX_DIMENSION);
            self.height = height.min(MAX_DIMENSION);
        }
    }

    pub fn update_position(&mut self, x: i32, y: i32) {
        if x > MIN_VALID_POS && y > MIN_VALID_POS {
            self.x = Some(x);
            self.y = Some(y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_HEIGHT, DEFAULT_WIDTH, WindowConfig};

    #[test]
    fn round_trip_parse_and_serialize() {
        let original = WindowConfig {
            width: 1280,
            height: 820,
            x: Some(120),
            y: Some(80),
        };
        let serialized = original.serialize();
        let parsed = WindowConfig::parse(&serialized);
        assert_eq!(parsed, original);
    }

    #[test]
    fn handles_missing_and_invalid_values() {
        let parsed = WindowConfig::parse("width=10\nheight=bad\nx=-32000\ny=50\nunknown=1\n");
        assert_eq!(parsed.width, 400);
        assert_eq!(parsed.height, DEFAULT_HEIGHT);
        assert_eq!(parsed.x, None);
        assert_eq!(parsed.y, Some(50));
    }

    #[test]
    fn load_and_save_file() {
        let dir = std::env::temp_dir().join(format!("ytm-lite-cfg-test-{}", std::process::id()));
        let path = dir.join("window.cfg");
        let cfg = WindowConfig {
            width: 960,
            height: 640,
            x: Some(42),
            y: Some(24),
        };
        cfg.save_to(&path).expect("save_to failed");
        let loaded = WindowConfig::load_from(&path);
        assert_eq!(loaded, cfg);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn missing_file_returns_default() {
        let path = std::env::temp_dir().join("ytm-lite-nonexistent-window.cfg");
        let loaded = WindowConfig::load_from(&path);
        assert_eq!(
            loaded,
            WindowConfig {
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                x: None,
                y: None,
            }
        );
    }
}
