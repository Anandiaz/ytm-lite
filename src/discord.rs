//! Lazy, fail-safe Discord Rich Presence integration via `discord-rich-presence`.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use discord_rich_presence::{DiscordIpc, DiscordIpcClient, activity};

/// Verified public YouTube Music Discord Application ID for Rich Presence.
pub const DEFAULT_CLIENT_ID: &str = "463151177836658699";

const RECONNECT_COOLDOWN: Duration = Duration::from_secs(10);
const MIN_UPDATE_INTERVAL: Duration = Duration::from_millis(1500);
const PERIODIC_RESYNC_INTERVAL: Duration = Duration::from_secs(30);
const MAX_FIELD_CHARS: usize = 128;
const MAX_IMAGE_URL_CHARS: usize = 256;

#[derive(Debug, Clone)]
struct DesiredTrack {
    track_id: String,
    title: String,
    artist: String,
    cover_url: Option<String>,
    is_playing: bool,
    position_sec: f32,
    duration_sec: u32,
    recorded_at: Instant,
}

type SentSignature = (String, String, String, Option<String>, bool, u32);

pub struct DiscordRpc {
    client_id: String,
    enabled: bool,
    client: Option<DiscordIpcClient>,
    last_connect_attempt: Option<Instant>,
    desired: Option<DesiredTrack>,
    last_sent_sig: Option<SentSignature>,
    last_sent_pos_sec: f32,
    last_sent_at: Option<Instant>,
    last_sent_started_playing: bool,
}

impl DiscordRpc {
    pub fn new(enabled: bool) -> Self {
        Self::new_with_client_id(DEFAULT_CLIENT_ID, enabled)
    }

    pub fn new_with_client_id(client_id: impl Into<String>, enabled: bool) -> Self {
        Self {
            client_id: client_id.into(),
            enabled,
            client: None,
            last_connect_attempt: None,
            desired: None,
            last_sent_sig: None,
            last_sent_pos_sec: 0.0,
            last_sent_at: None,
            last_sent_started_playing: false,
        }
    }

    #[cfg(test)]
    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            self.disconnect();
        } else {
            // Allow immediate lazy connect on next track update.
            self.last_connect_attempt = None;
            self.last_sent_sig = None;
            self.last_sent_at = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_track(
        &mut self,
        track_id: &str,
        title: &str,
        artist: &str,
        cover_url: Option<&str>,
        is_playing: bool,
        position_sec: f32,
        duration_sec: u32,
    ) {
        if !self.enabled {
            return;
        }

        self.desired = Some(DesiredTrack {
            track_id: track_id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            cover_url: cover_url.map(str::to_string),
            is_playing,
            position_sec: position_sec.max(0.0),
            duration_sec,
            recorded_at: Instant::now(),
        });
        self.flush_if_due();
    }

    /// Sends the latest desired track to Discord once rate-limit cooldown has elapsed.
    pub fn flush_if_due(&mut self) {
        if !self.enabled {
            return;
        }
        let Some(desired) = self.desired.clone() else {
            return;
        };

        let mut pos_clamped = if desired.is_playing {
            desired.position_sec + desired.recorded_at.elapsed().as_secs_f32()
        } else {
            desired.position_sec
        }
        .max(0.0);
        if desired.duration_sec > 0 {
            pos_clamped = pos_clamped.min(desired.duration_sec as f32);
        }

        let sig: SentSignature = (
            desired.track_id.clone(),
            desired.title.clone(),
            desired.artist.clone(),
            desired.cover_url.clone(),
            desired.is_playing,
            desired.duration_sec,
        );

        let sig_changed = self.last_sent_sig.as_ref() != Some(&sig) || self.client.is_none();
        let seeked_significantly = if desired.is_playing
            && desired.duration_sec > 0
            && desired.position_sec > 0.5
            && self.last_sent_started_playing
        {
            self.last_sent_at.is_some_and(|t| {
                let expected = self.last_sent_pos_sec + t.elapsed().as_secs_f32();
                (pos_clamped - expected).abs() > 3.5
            })
        } else {
            false
        };
        let periodic_resync = desired.is_playing
            && self
                .last_sent_at
                .is_some_and(|t| t.elapsed() >= PERIODIC_RESYNC_INTERVAL);

        if !sig_changed && !seeked_significantly && !periodic_resync {
            return;
        }

        // Rate-limit gate: keep `desired` intact without advancing `last_sent_sig` so
        // the next flush automatically converges Discord onto the latest track.
        if self
            .last_sent_at
            .is_some_and(|t| t.elapsed() < MIN_UPDATE_INTERVAL)
        {
            return;
        }

        if !self.ensure_connected() {
            return;
        }

        let details = sanitize_rpc_text(&desired.title, "Unknown Track");
        let state_raw = if desired.artist.trim().is_empty() {
            if desired.is_playing {
                "Listening on YTM-rust".to_string()
            } else {
                "Paused • YTM-rust".to_string()
            }
        } else if desired.is_playing {
            desired.artist.trim().to_string()
        } else {
            format!("{} (Paused)", desired.artist.trim())
        };
        let state = sanitize_rpc_text(&state_raw, "YTM-rust");

        let mut assets = activity::Assets::new()
            .large_text("YTM-rust")
            .small_text(if desired.is_playing {
                "Playing"
            } else {
                "Paused"
            });

        if let Some(ref url) = desired.cover_url
            && is_valid_rpc_image_url(url)
        {
            assets = assets.large_image(url);
        }

        let mut payload = activity::Activity::new()
            .activity_type(activity::ActivityType::Listening)
            .status_display_type(activity::StatusDisplayType::Details)
            .details(&details)
            .state(&state)
            .assets(assets);

        if desired.is_playing && desired.duration_sec > 0 {
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            let start_ms = now_ms - (pos_clamped as i64 * 1000);
            let end_ms = start_ms + (i64::from(desired.duration_sec) * 1000);
            payload = payload.timestamps(activity::Timestamps::new().start(start_ms).end(end_ms));
        }

        if let Some(client) = self.client.as_mut() {
            if client.set_activity(payload).is_ok() {
                self.last_sent_sig = Some(sig);
                self.last_sent_pos_sec = pos_clamped;
                self.last_sent_at = Some(Instant::now());
                self.last_sent_started_playing = desired.position_sec > 0.5;
            } else {
                // Discord Desktop may have closed; keep `desired` and retry after cooldown.
                self.disconnect();
                self.last_connect_attempt = Some(Instant::now());
            }
        }
    }

    pub fn clear(&mut self) {
        self.desired = None;
        self.last_sent_sig = None;
        self.last_sent_at = None;
        self.last_sent_started_playing = false;
        if let Some(client) = self.client.as_mut()
            && client.clear_activity().is_err()
        {
            self.disconnect();
        }
    }

    fn ensure_connected(&mut self) -> bool {
        if self.client.is_some() {
            return true;
        }
        if let Some(last) = self.last_connect_attempt
            && last.elapsed() < RECONNECT_COOLDOWN
        {
            return false;
        }
        self.last_connect_attempt = Some(Instant::now());

        let mut client = DiscordIpcClient::new(&self.client_id);
        if client.connect().is_ok() {
            self.client = Some(client);
            true
        } else {
            false
        }
    }

    fn disconnect(&mut self) {
        self.last_sent_sig = None;
        self.last_sent_at = None;
        self.last_sent_started_playing = false;
        if let Some(mut client) = self.client.take() {
            let _ = client.clear_activity();
            let _ = client.close();
        }
    }
}

impl Drop for DiscordRpc {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn is_valid_rpc_image_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && url.len() <= MAX_IMAGE_URL_CHARS
}

/// Discord rejects empty or 1-character `details`/`state` fields and strings > 128 chars.
fn sanitize_rpc_text(input: &str, fallback: &str) -> String {
    let trimmed = input.trim();
    let base = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    let mut out: String = base.chars().take(MAX_FIELD_CHARS).collect();
    if out.chars().count() < 2 {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_rpc_text_bounds() {
        assert_eq!(sanitize_rpc_text("", "Fallback"), "Fallback");
        assert_eq!(sanitize_rpc_text("A", "Fallback"), "A ");
        let long = "x".repeat(200);
        assert_eq!(sanitize_rpc_text(&long, "Fallback").chars().count(), 128);
    }

    #[test]
    fn validates_rpc_image_url_length_and_scheme() {
        assert!(is_valid_rpc_image_url("https://lh3.googleusercontent.com/abc=w240-h240"));
        assert!(!is_valid_rpc_image_url("data:image/png;base64,abc"));
        let too_long = format!("https://example.com/{}", "a".repeat(250));
        assert!(!is_valid_rpc_image_url(&too_long));
    }

    #[test]
    #[ignore]
    fn diag_discord_rpc() {
        let mut rpc = DiscordRpc::new(true);
        rpc.update_track(
            "LyorMhAGkxE",
            "Interviewer",
            "Ado",
            None,
            true,
            12.0,
            268,
        );
        assert!(
            rpc.is_connected(),
            "Failed to connect to local Discord IPC with client_id={DEFAULT_CLIENT_ID}"
        );
        println!("[DISCORD OK] connected and set activity for client_id={DEFAULT_CLIENT_ID}");
        rpc.clear();
    }
}
