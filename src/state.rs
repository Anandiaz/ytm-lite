use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTrack {
    pub video_id: String,
    pub list_id: Option<String>,
    pub time_sec: u32,
}

pub fn is_valid_video_id(s: &str) -> bool {
    (5..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_valid_list_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl LastTrack {
    pub fn state_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("ytm-lite").join("last_track.cfg")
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
        let mut list_id: Option<String> = None;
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
                "list_id" if is_valid_list_id(value) => {
                    list_id = Some(value.to_string());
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
            list_id,
            time_sec,
        })
    }

    pub fn serialize(&self) -> String {
        let mut out = format!("video_id={}\ntime_sec={}\n", self.video_id, self.time_sec);
        if let Some(ref list) = self.list_id
            && is_valid_list_id(list)
        {
            out.push_str(&format!("list_id={list}\n"));
        }
        out
    }

    /// Parses an IPC payload of the form `video_id|list_id|time_sec`.
    pub fn from_ipc_payload(payload: &str) -> Option<Self> {
        let mut parts = payload.split('|');
        let video_id = parts.next()?.trim();
        let list_raw = parts.next()?.trim();
        let time_raw = parts.next()?.trim();

        if !is_valid_video_id(video_id) {
            return None;
        }
        let list_id = if !list_raw.is_empty() && is_valid_list_id(list_raw) {
            Some(list_raw.to_string())
        } else {
            None
        };
        let time_sec = time_raw.parse::<u32>().ok()?;

        Some(Self {
            video_id: video_id.to_string(),
            list_id,
            time_sec,
        })
    }

    pub fn startup_url(&self) -> String {
        match &self.list_id {
            Some(list) if is_valid_list_id(list) => {
                format!(
                    "https://music.youtube.com/watch?v={}&list={list}",
                    self.video_id
                )
            }
            _ => format!("https://music.youtube.com/watch?v={}", self.video_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_parse_and_serialize() {
        let track = LastTrack {
            video_id: "dQw4w9WgXcQ".to_string(),
            list_id: Some("PL12345_abc-DEF".to_string()),
            time_sec: 95,
        };
        let serialized = track.serialize();
        assert_eq!(LastTrack::parse(&serialized), Some(track));
    }

    #[test]
    fn rejects_invalid_video_id_and_sanitizes_list_id() {
        assert_eq!(LastTrack::parse("video_id=bad\ntime_sec=10\n"), None);
        assert_eq!(
            LastTrack::parse("video_id=abc$def\ntime_sec=10\n"),
            None
        );
        let parsed = LastTrack::parse("video_id=abcDE123456\nlist_id=bad!id\ntime_sec=42\n")
            .expect("should parse valid video_id");
        assert_eq!(parsed.list_id, None);
        assert_eq!(parsed.time_sec, 42);
    }

    #[test]
    fn parses_ipc_payload() {
        let t1 = LastTrack::from_ipc_payload("dQw4w9WgXcQ|RDAMVMdQw4w9WgXcQ|123").unwrap();
        assert_eq!(t1.video_id, "dQw4w9WgXcQ");
        assert_eq!(t1.list_id.as_deref(), Some("RDAMVMdQw4w9WgXcQ"));
        assert_eq!(t1.time_sec, 123);

        let t2 = LastTrack::from_ipc_payload("dQw4w9WgXcQ||0").unwrap();
        assert_eq!(t2.list_id, None);
        assert_eq!(t2.time_sec, 0);

        assert_eq!(LastTrack::from_ipc_payload("x||10"), None);
        assert_eq!(LastTrack::from_ipc_payload("dQw4w9WgXcQ||abc"), None);
    }

    #[test]
    fn builds_startup_url_with_and_without_list() {
        let with_list = LastTrack {
            video_id: "dQw4w9WgXcQ".to_string(),
            list_id: Some("LM".to_string()),
            time_sec: 12,
        };
        assert_eq!(
            with_list.startup_url(),
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=LM"
        );

        let without_list = LastTrack {
            video_id: "dQw4w9WgXcQ".to_string(),
            list_id: None,
            time_sec: 12,
        };
        assert_eq!(
            without_list.startup_url(),
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn load_and_save_file() {
        let dir = std::env::temp_dir().join(format!("ytm-lite-state-test-{}", std::process::id()));
        let path = dir.join("last_track.cfg");
        let track = LastTrack {
            video_id: "dQw4w9WgXcQ".to_string(),
            list_id: Some("LM".to_string()),
            time_sec: 67,
        };
        track.save_to(&path).expect("save_to failed");
        assert_eq!(LastTrack::load_from(&path), Some(track));

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }
}
