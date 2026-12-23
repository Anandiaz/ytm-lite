//! Single-instance mutex guard, key=value config/state persistence, and live Win32 RAM query.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::{AppSettings, AudioQuality};

pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 800;
const MIN_WIDTH: u32 = 400;
const MIN_HEIGHT: u32 = 300;
const MAX_DIMENSION: u32 = 10000;
const MIN_VALID_POS: i32 = -10000;

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
#[cfg(target_os = "windows")]
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
#[cfg(target_os = "windows")]
use windows::core::w;

/// Process-lifetime single-instance guard backed by Win32 `CreateMutexW("Local\\ytm-rust")`.
pub struct InstanceGuard {
    #[cfg(target_os = "windows")]
    handle: HANDLE,
}

impl InstanceGuard {
    pub fn acquire() -> Option<Self> {
        #[cfg(target_os = "windows")]
        {
            let handle = unsafe { CreateMutexW(None, false, w!("Local\\ytm-rust")) }.ok()?;
            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS {
                let _ = unsafe { CloseHandle(handle) };
                return None;
            }
            Some(Self { handle })
        }

        #[cfg(not(target_os = "windows"))]
        {
            Some(Self {})
        }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

/// Returns current process Private Working Set RAM in MiB — matching Task Manager's
/// "Memory" column on Windows 10/11 (with fallback for older builds).
pub fn current_process_ram_mb() -> f32 {
    #[cfg(target_os = "windows")]
    {
        let proc_handle = unsafe { GetCurrentProcess() };
        let mut pmc2 = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            ..Default::default()
        };
        let ok2 = unsafe {
            K32GetProcessMemoryInfo(
                proc_handle,
                (&mut pmc2 as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(),
                pmc2.cb,
            )
        };
        if ok2.as_bool() && pmc2.PrivateWorkingSetSize > 0 {
            return (pmc2.PrivateWorkingSetSize as f64 / (1024.0 * 1024.0)) as f32;
        }

        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            K32GetProcessMemoryInfo(
                proc_handle,
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                pmc.cb,
            )
        };
        if ok.as_bool() {
            let bytes = if pmc.WorkingSetSize > 0 {
                pmc.WorkingSetSize
            } else {
                pmc.PrivateUsage
            };
            (bytes as f64 / (1024.0 * 1024.0)) as f32
        } else {
            0.0
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        0.0
    }
}

/// Hints Windows to reclaim cold resident pages (e.g. when hidden to tray or clearing cache).
pub fn trim_working_set() {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            let _ = K32EmptyWorkingSet(GetCurrentProcess());
        }
    }
}

fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ytm-rust")
}

fn quality_to_key(q: AudioQuality) -> &'static str {
    match q {
        AudioQuality::Low => "low",
        AudioQuality::Normal => "normal",
        AudioQuality::High => "high",
    }
}

fn quality_from_key(s: &str) -> Option<AudioQuality> {
    match s.trim().to_ascii_lowercase().as_str() {
        "low" | "48k" => Some(AudioQuality::Low),
        "normal" | "128k" => Some(AudioQuality::Normal),
        "high" | "256k" => Some(AudioQuality::High),
        _ => None,
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn sanitize_single_line(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect()
}

pub fn is_valid_video_id(s: &str) -> bool {
    (5..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub const DEFAULT_VOLUME_PCT: u8 = 72;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedConfig {
    pub width: u32,
    pub height: u32,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub audio_quality: AudioQuality,
    pub discord_rpc: bool,
    pub close_to_tray: bool,
    pub resume_last_track: bool,
    pub normalize_volume: bool,
    pub auto_mix: bool,
    pub show_metrics: bool,
    pub volume: u8,
    pub listen_relay_url: String,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        Self {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            x: None,
            y: None,
            audio_quality: AudioQuality::Normal,
            discord_rpc: true,
            close_to_tray: true,
            resume_last_track: true,
            normalize_volume: false,
            auto_mix: true,
            show_metrics: true,
            volume: DEFAULT_VOLUME_PCT,
            listen_relay_url: String::new(),
        }
    }
}

impl PersistedConfig {
    pub fn config_path() -> PathBuf {
        app_data_dir().join("config.cfg")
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

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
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
                "audio_quality" => {
                    if let Some(q) = quality_from_key(value) {
                        cfg.audio_quality = q;
                    }
                }
                "discord_rpc" => {
                    if let Some(b) = parse_bool(value) {
                        cfg.discord_rpc = b;
                    }
                }
                "close_to_tray" => {
                    if let Some(b) = parse_bool(value) {
                        cfg.close_to_tray = b;
                    }
                }
                "resume_last_track" => {
                    if let Some(b) = parse_bool(value) {
                        cfg.resume_last_track = b;
                    }
                }
                "normalize_volume" => {
                    if let Some(b) = parse_bool(value) {
                        cfg.normalize_volume = b;
                    }
                }
                "auto_mix" => {
                    if let Some(b) = parse_bool(value) {
                        cfg.auto_mix = b;
                    }
                }
                "show_metrics" => {
                    if let Some(b) = parse_bool(value) {
                        cfg.show_metrics = b;
                    }
                }
                "volume" => {
                    if let Ok(v) = value.parse::<f32>()
                        && v.is_finite()
                    {
                        if value.contains('.') && (0.0..=1.0).contains(&v) {
                            cfg.set_volume_f32(v);
                        } else {
                            cfg.volume = v.clamp(0.0, 100.0).round() as u8;
                        }
                    }
                }
                "listen_relay_url" => {
                    cfg.listen_relay_url = sanitize_single_line(value).trim().to_string();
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
        out.push_str(&format!(
            "audio_quality={}\ndiscord_rpc={}\nclose_to_tray={}\nresume_last_track={}\nnormalize_volume={}\nauto_mix={}\nshow_metrics={}\nvolume={}\nlisten_relay_url={}\n",
            quality_to_key(self.audio_quality),
            self.discord_rpc,
            self.close_to_tray,
            self.resume_last_track,
            self.normalize_volume,
            self.auto_mix,
            self.show_metrics,
            self.volume.min(100),
            sanitize_single_line(&self.listen_relay_url).trim()
        ));
        out
    }

    pub fn volume_f32(&self) -> f32 {
        f32::from(self.volume.min(100)) / 100.0
    }

    pub fn set_volume_f32(&mut self, vol: f32) {
        if vol.is_finite() {
            self.volume = (vol.clamp(0.0, 1.0) * 100.0).round() as u8;
        }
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

    pub fn apply_to_settings(&self, settings: &mut AppSettings) {
        settings.audio_quality = self.audio_quality;
        settings.discord_rpc = self.discord_rpc;
        settings.close_to_tray = self.close_to_tray;
        settings.resume_last_track = self.resume_last_track;
        settings.normalize_volume = self.normalize_volume;
        settings.auto_mix = self.auto_mix;
        settings.show_metrics = self.show_metrics;
    }

    pub fn update_from_settings(&mut self, settings: &AppSettings) {
        self.audio_quality = settings.audio_quality;
        self.discord_rpc = settings.discord_rpc;
        self.close_to_tray = settings.close_to_tray;
        self.resume_last_track = settings.resume_last_track;
        self.normalize_volume = settings.normalize_volume;
        self.auto_mix = settings.auto_mix;
        self.show_metrics = settings.show_metrics;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTrack {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub time_sec: u32,
}

impl LastTrack {
    pub fn state_path() -> PathBuf {
        app_data_dir().join("last_track.cfg")
    }

    pub fn load() -> Option<Self> {
        Self::load_from(&Self::state_path())
    }

    pub fn save(&self) {
        let _ = self.save_to(&Self::state_path());
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let content = fs::read_to_string(path).ok()?;
        Self::parse(&content)
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.serialize())
    }

    pub fn parse(content: &str) -> Option<Self> {
        let mut video_id: Option<String> = None;
        let mut title = String::new();
        let mut artist = String::new();
        let mut time_sec: u32 = 0;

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
                "video_id" if is_valid_video_id(value) => {
                    video_id = Some(value.to_string());
                }
                "title" => {
                    title = value.to_string();
                }
                "artist" => {
                    artist = value.to_string();
                }
                "time_sec" => {
                    if let Ok(t) = value.parse::<u32>() {
                        time_sec = t;
                    }
                }
                _ => {}
            }
        }

        Some(Self {
            video_id: video_id?,
            title,
            artist,
            time_sec,
        })
    }

    pub fn serialize(&self) -> String {
        format!(
            "video_id={}\ntitle={}\nartist={}\ntime_sec={}\n",
            self.video_id.trim(),
            sanitize_single_line(&self.title),
            sanitize_single_line(&self.artist),
            self.time_sec
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_config_round_trip() {
        let original = PersistedConfig {
            width: 1440,
            height: 900,
            x: Some(120),
            y: Some(64),
            audio_quality: AudioQuality::High,
            discord_rpc: false,
            close_to_tray: false,
            resume_last_track: true,
            normalize_volume: true,
            auto_mix: false,
            show_metrics: false,
            volume: 42,
            listen_relay_url: "https://ytm-rust-relay.example.workers.dev".to_string(),
        };
        let serialized = original.serialize();
        let parsed = PersistedConfig::parse(&serialized);
        assert_eq!(parsed, original);
    }

    #[test]
    fn persisted_config_handles_invalid_and_clamps() {
        let parsed = PersistedConfig::parse(
            "width=10\nheight=bad\nx=-32000\ny=40\naudio_quality=bogus\ndiscord_rpc=0\nvolume=150\nunknown=1\n",
        );
        assert_eq!(parsed.width, MIN_WIDTH);
        assert_eq!(parsed.height, DEFAULT_HEIGHT);
        assert_eq!(parsed.x, None);
        assert_eq!(parsed.y, Some(40));
        assert_eq!(parsed.audio_quality, AudioQuality::Normal);
        assert!(!parsed.discord_rpc);
        assert!(parsed.close_to_tray);
        assert_eq!(parsed.volume, 100);

        let parsed_frac = PersistedConfig::parse("volume=0.35\n");
        assert_eq!(parsed_frac.volume, 35);
        assert!((parsed_frac.volume_f32() - 0.35).abs() < 0.001);

        let parsed_bad_vol = PersistedConfig::parse("volume=nope\n");
        assert_eq!(parsed_bad_vol.volume, DEFAULT_VOLUME_PCT);
    }

    #[test]
    fn persisted_config_file_round_trip_and_missing_default() {
        let dir = std::env::temp_dir().join(format!("ytm-rust-cfg-test-{}", std::process::id()));
        let path = dir.join("config.cfg");
        let missing = dir.join("missing.cfg");
        assert_eq!(PersistedConfig::load_from(&missing), PersistedConfig::default());

        let cfg = PersistedConfig {
            width: 1024,
            height: 700,
            x: Some(30),
            y: Some(20),
            audio_quality: AudioQuality::Low,
            discord_rpc: true,
            close_to_tray: true,
            resume_last_track: false,
            normalize_volume: true,
            auto_mix: true,
            show_metrics: true,
            volume: 85,
            listen_relay_url: "https://relay.example.com".to_string(),
        };
        cfg.save_to(&path).expect("save_to failed");
        assert_eq!(PersistedConfig::load_from(&path), cfg);

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn last_track_round_trip_and_unicode() {
        let track = LastTrack {
            video_id: "pgXpM4l_MwI".to_string(),
            title: "唱 (Show) = Live".to_string(),
            artist: "Ado".to_string(),
            time_sec: 102,
        };
        let serialized = track.serialize();
        assert_eq!(LastTrack::parse(&serialized), Some(track));
    }

    #[test]
    fn last_track_rejects_invalid_video_id_and_sanitizes_newlines() {
        assert_eq!(LastTrack::parse("video_id=bad\ntime_sec=10\n"), None);
        assert_eq!(LastTrack::parse("video_id=abc$def\ntime_sec=10\n"), None);

        let track = LastTrack {
            video_id: "F64yFFnZfkI".to_string(),
            title: "Line1\nLine2".to_string(),
            artist: "Yorushika\r\nBand".to_string(),
            time_sec: 55,
        };
        let parsed = LastTrack::parse(&track.serialize()).expect("should parse");
        assert_eq!(parsed.video_id, "F64yFFnZfkI");
        assert_eq!(parsed.title, "Line1 Line2");
        assert_eq!(parsed.artist, "Yorushika  Band");
        assert_eq!(parsed.time_sec, 55);
    }

    #[test]
    fn last_track_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("ytm-rust-track-test-{}", std::process::id()));
        let path = dir.join("last_track.cfg");
        let track = LastTrack {
            video_id: "4NRXx6U8ABQ".to_string(),
            title: "Blinding Lights".to_string(),
            artist: "The Weeknd".to_string(),
            time_sec: 88,
        };
        track.save_to(&path).expect("save_to failed");
        assert_eq!(LastTrack::load_from(&path), Some(track));

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn current_process_ram_mb_is_positive() {
        let ram = current_process_ram_mb();
        assert!(ram > 0.0 && ram < 10_000.0, "unexpected ram_mb: {ram}");
    }
}
