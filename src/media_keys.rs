//! Windows System Media Transport Controls (SMTC) integration via `souvlaki`.

use std::ffi::c_void;
use std::time::Duration;

use crossbeam_channel::Sender;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKeyEvent {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    SeekToSec(u32),
}

pub struct MediaKeys {
    controls: Option<MediaControls>,
}

impl MediaKeys {
    /// Initializes Windows SMTC media controls bound to `hwnd`.
    /// Falls back to a safe no-op if `hwnd` is `None`/null or if SMTC init fails.
    pub fn new(hwnd: Option<*mut c_void>, tx: Sender<MediaKeyEvent>) -> Self {
        let valid_hwnd = hwnd.filter(|ptr| !ptr.is_null());
        #[cfg(target_os = "windows")]
        if valid_hwnd.is_none() {
            return Self { controls: None };
        }

        let config = PlatformConfig {
            display_name: "YTM-rust",
            dbus_name: "ytm_rust",
            hwnd: valid_hwnd,
        };

        let Ok(mut controls) = MediaControls::new(config) else {
            return Self { controls: None };
        };

        let attach_res = controls.attach(move |event: MediaControlEvent| {
            let mapped = match event {
                MediaControlEvent::Play => Some(MediaKeyEvent::Play),
                MediaControlEvent::Pause => Some(MediaKeyEvent::Pause),
                MediaControlEvent::Toggle => Some(MediaKeyEvent::Toggle),
                MediaControlEvent::Next => Some(MediaKeyEvent::Next),
                MediaControlEvent::Previous => Some(MediaKeyEvent::Previous),
                MediaControlEvent::Stop => Some(MediaKeyEvent::Stop),
                MediaControlEvent::SetPosition(pos) => {
                    Some(MediaKeyEvent::SeekToSec(pos.0.as_secs().min(u32::MAX as u64) as u32))
                }
                _ => None,
            };
            if let Some(ev) = mapped {
                let _ = tx.try_send(ev);
            }
        });

        if attach_res.is_err() {
            return Self { controls: None };
        }

        Self {
            controls: Some(controls),
        }
    }

    pub fn update_metadata(
        &mut self,
        title: &str,
        artist: &str,
        album: Option<&str>,
        cover_url: Option<&str>,
        duration_sec: Option<u32>,
    ) {
        let Some(controls) = self.controls.as_mut() else {
            return;
        };

        let metadata = MediaMetadata {
            title: Some(title),
            artist: Some(artist),
            album,
            cover_url,
            duration: duration_sec.map(|s| Duration::from_secs(u64::from(s))),
        };
        let _ = controls.set_metadata(metadata);
    }

    pub fn set_playback(&mut self, is_playing: bool, position_sec: Option<f32>) {
        let Some(controls) = self.controls.as_mut() else {
            return;
        };

        let progress = position_sec
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(|s| MediaPosition(Duration::from_secs_f32(s)));

        let playback = if is_playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        };
        let _ = controls.set_playback(playback);
    }

    pub fn set_stopped(&mut self) {
        let Some(controls) = self.controls.as_mut() else {
            return;
        };
        let _ = controls.set_playback(MediaPlayback::Stopped);
    }
}
