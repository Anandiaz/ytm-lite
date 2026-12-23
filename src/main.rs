#![windows_subsystem = "windows"]

mod api;
mod audio;
mod discord;
mod listen;
mod media_keys;
mod model;
mod persist;
mod theme;
mod thumbs;
mod tray;
mod ui;

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::api::{ApiCommand, ApiEvent, CoreHandle};
use crate::audio::AudioEngine;
use crate::discord::DiscordRpc;
use crate::listen::{ListenEvent, ListenManager, ListenSyncState};
use crate::media_keys::{MediaKeyEvent, MediaKeys};
use crate::model::{AppState, ListenRole, Screen, Track, UiAction, format_bytes};
use crate::persist::{InstanceGuard, LastTrack, PersistedConfig};
use crate::thumbs::ThumbSize;
use crate::tray::{AppTray, TrayAction};
use crate::ui::ThumbTextureCache;

const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon-32.rgba");

struct YtmNativeApp {
    state: AppState,
    thumbs: ThumbTextureCache,
    config: PersistedConfig,
    session_bytes: Arc<AtomicU64>,
    core: Option<CoreHandle>,
    audio: AudioEngine,
    tray: Option<AppTray>,
    media_keys: MediaKeys,
    media_rx: Receiver<MediaKeyEvent>,
    discord: DiscordRpc,
    listen: ListenManager,

    window_visible: bool,
    force_quit: bool,
    pending_play_id: Option<String>,
    pending_resume_seek: Option<f32>,
    pending_guest_paused: bool,
    suppress_listen_broadcast: bool,
    stream_recovery_count: u8,
    last_audio_error: Option<String>,
    prev_track_ended: bool,
    last_metrics_poll: Instant,
    last_listen_heartbeat: Instant,
    last_presence_key: Option<(String, bool)>,
    last_smtc_track_id: Option<String>,
    last_smtc_playing: Option<bool>,
}

impl YtmNativeApp {
    fn new(cc: &eframe::CreationContext<'_>, config: PersistedConfig) -> Self {
        theme::apply_theme(&cc.egui_ctx);

        let session_bytes = Arc::new(AtomicU64::new(0));
        let mut state = AppState::empty();
        config.apply_to_settings(&mut state.settings);
        state.player.volume = config.volume_f32();
        state.listen.relay_url = config.listen_relay_url.clone();
        state.ram_mb_display = persist::current_process_ram_mb();

        // Restore last track metadata (paused at saved position) when resume is enabled.
        let mut pending_resume_seek = None;
        if state.settings.resume_last_track
            && let Some(last) = LastTrack::load()
            && !last.video_id.is_empty()
        {
            state.player.current_track = Some(Track {
                id: last.video_id,
                title: if last.title.is_empty() {
                    "Lagu terakhir".into()
                } else {
                    last.title
                },
                artist: last.artist,
                album: String::new(),
                duration_sec: last.time_sec.max(1),
                plays_label: String::new(),
                accent_rgb: [0xE1, 0x1D, 0x48],
                accent_rgb_2: [0x4C, 0x1D, 0x95],
                thumbnail_url: None,
            });
            state.player.position_sec = last.time_sec as f32;
            state.player.is_playing = false;
            if last.time_sec > 0 {
                pending_resume_seek = Some(last.time_sec as f32);
            }
        }

        let core = match CoreHandle::spawn(Arc::clone(&session_bytes)) {
            Ok(handle) => {
                state.is_loading = true;
                let _ = handle.send(ApiCommand::CheckAuth);
                let _ = handle.send(ApiCommand::LoadHome);
                Some(handle)
            }
            Err(err) => {
                state.set_error(format!("Gagal memulai core thread: {err}"));
                None
            }
        };

        let audio = AudioEngine::new(Arc::clone(&session_bytes));
        audio.set_volume(state.player.volume);
        audio.set_normalize_volume(state.settings.normalize_volume);

        let tray = AppTray::new(state.settings.audio_quality).ok();

        let (media_tx, media_rx) = crossbeam_channel::unbounded();
        let hwnd = extract_hwnd(cc);
        let media_keys = MediaKeys::new(hwnd, media_tx);

        let discord = DiscordRpc::new(state.settings.discord_rpc);

        Self {
            state,
            thumbs: ThumbTextureCache::default(),
            config,
            session_bytes,
            core,
            audio,
            tray,
            media_keys,
            media_rx,
            discord,
            listen: ListenManager::new(),
            window_visible: true,
            force_quit: false,
            pending_play_id: None,
            pending_resume_seek,
            pending_guest_paused: false,
            suppress_listen_broadcast: false,
            stream_recovery_count: 0,
            last_audio_error: None,
            prev_track_ended: false,
            last_metrics_poll: Instant::now() - Duration::from_secs(5),
            last_listen_heartbeat: Instant::now(),
            last_presence_key: None,
            last_smtc_track_id: None,
            last_smtc_playing: None,
        }
    }

    fn request_play_track(&mut self, track: Track) {
        let video_id = track.id.clone();
        let title = track.title.clone();
        let artist = track.artist.clone();
        let duration_sec = track.duration_sec;
        // Immediately stop the previous track so no stale EOF/error poll fires while resolving.
        self.audio.stop();
        self.pending_play_id = Some(video_id.clone());
        self.pending_resume_seek = None;
        self.stream_recovery_count = 0;
        self.last_audio_error = None;
        self.prev_track_ended = false;
        // Guarantee current_track is always inside queue so play_next() never jumps randomly.
        if !self.state.player.queue.iter().any(|q| q.id == video_id) {
            self.state.player.queue = vec![track.clone()];
        }
        self.state.play_track(track);
        self.state.player.lyrics.clear();
        self.state.player.lyrics_synced = false;
        self.state.player.active_lyric_idx = 0;
        self.state.player.last_scrolled_lyric_idx = None;

        if let Some(ref core) = self.core {
            let _ = core.send(ApiCommand::ResolveStream {
                video_id: video_id.clone(),
                quality: self.state.settings.audio_quality,
            });
            let _ = core.send(ApiCommand::LoadTrackExtras {
                video_id,
                title,
                artist,
                duration_sec,
            });
        }
        self.sync_external_presence(true);
        self.broadcast_listen_state();
    }

    fn toggle_play_pause(&mut self) {
        let snap = self.audio.snapshot();
        if snap.track_id.is_none()
            && let Some(track) = self.state.player.current_track.clone()
        {
            let resume_pos = self.pending_resume_seek.take();
            self.request_play_track(track);
            self.pending_resume_seek = resume_pos;
            return;
        }
        self.audio.toggle_play();
        if self.state.listen.role == ListenRole::Host {
            let next_playing = !self.state.player.is_playing;
            self.state.player.is_playing = next_playing;
            self.broadcast_listen_state();
        }
    }

    fn broadcast_listen_state(&mut self) {
        if self.suppress_listen_broadcast || self.state.listen.role != ListenRole::Host {
            return;
        }
        let Some(ref track) = self.state.player.current_track else {
            return;
        };
        let sync = ListenSyncState {
            video_id: track.id.clone(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            duration_sec: track.duration_sec,
            thumbnail_url: track.thumbnail_url.clone(),
            position_sec: self.state.player.position_sec.max(0.0),
            is_playing: self.state.player.is_playing,
            sent_at_ms: listen::now_epoch_ms(),
        };
        self.listen.broadcast_sync(sync);
        self.last_listen_heartbeat = Instant::now();
    }

    fn poll_listen(&mut self) {
        let events = self.listen.poll_events();
        for ev in events {
            match ev {
                ListenEvent::HostStarted {
                    invite,
                    room_code,
                    port,
                } => {
                    self.state.listen.role = ListenRole::Host;
                    self.state.listen.invite_text = invite;
                    self.state.listen.room_code = room_code;
                    self.state.listen.port = port;
                    self.state.listen.status_msg = Some("Room aktif. Bagikan undangan ke teman.".into());
                    self.broadcast_listen_state();
                }
                ListenEvent::Joined { invite, room_code } => {
                    self.state.listen.role = ListenRole::Guest;
                    self.state.listen.invite_text = invite;
                    self.state.listen.room_code = room_code;
                    self.state.listen.status_msg = Some("Terhubung ke room host.".into());
                }
                ListenEvent::MembersUpdated(members) => {
                    self.state.listen.members = members;
                }
                ListenEvent::SyncReceived(sync) => {
                    if self.state.listen.role != ListenRole::Guest {
                        continue;
                    }
                    let now_ms = listen::now_epoch_ms();
                    let elapsed = if sync.is_playing {
                        (now_ms.saturating_sub(sync.sent_at_ms) as f32 / 1000.0).min(3.0)
                    } else {
                        0.0
                    };
                    let target_pos = (sync.position_sec + elapsed).max(0.0);
                    let cur_same = self
                        .state
                        .player
                        .current_track
                        .as_ref()
                        .is_some_and(|t| t.id == sync.video_id);

                    self.suppress_listen_broadcast = true;
                    if !cur_same {
                        let track = Track {
                            id: sync.video_id,
                            title: if sync.title.is_empty() {
                                "Lagu Room".into()
                            } else {
                                sync.title
                            },
                            artist: sync.artist,
                            album: String::new(),
                            duration_sec: sync.duration_sec.max(1),
                            plays_label: String::new(),
                            accent_rgb: [0xE1, 0x1D, 0x48],
                            accent_rgb_2: [0x4C, 0x1D, 0x95],
                            thumbnail_url: sync.thumbnail_url,
                        };
                        self.state.player.queue = vec![track.clone()];
                        self.request_play_track(track);
                        self.pending_resume_seek = if target_pos > 1.0 {
                            Some(target_pos)
                        } else {
                            None
                        };
                        self.pending_guest_paused = !sync.is_playing;
                    } else {
                        if sync.is_playing {
                            self.pending_guest_paused = false;
                            if !self.state.player.is_playing {
                                self.audio.resume();
                            }
                        } else if self.state.player.is_playing {
                            self.audio.pause();
                        }
                        if (self.state.player.position_sec - target_pos).abs() > 2.0 {
                            self.audio.seek(target_pos);
                            self.state.player.position_sec = target_pos;
                        }
                    }
                    self.suppress_listen_broadcast = false;
                }
                ListenEvent::Status(msg) => {
                    self.state.listen.status_msg = Some(msg);
                }
                ListenEvent::Error(msg) => {
                    self.state.listen.status_msg = Some(msg.clone());
                    self.state.set_error(format!("Listen Together: {msg}"));
                }
                ListenEvent::Disconnected(reason) => {
                    self.listen.leave();
                    self.state.listen.role = ListenRole::Off;
                    self.state.listen.room_code.clear();
                    self.state.listen.invite_text.clear();
                    self.state.listen.members.clear();
                    self.pending_guest_paused = false;
                    self.state.listen.status_msg = Some(reason);
                }
            }
        }

        if self.state.listen.role == ListenRole::Host
            && self.state.player.is_playing
            && self.last_listen_heartbeat.elapsed() >= Duration::from_secs(5)
        {
            self.broadcast_listen_state();
        }
    }

    fn append_unique_to_queue(&mut self, incoming: &[Track]) -> Option<Track> {
        let cur_id = self
            .state
            .player
            .current_track
            .as_ref()
            .map(|t| t.id.as_str());
        let mut first_added: Option<Track> = None;
        for t in incoming {
            if self.state.player.queue.len() >= 100 {
                break;
            }
            if cur_id == Some(t.id.as_str()) {
                continue;
            }
            if !self.state.player.queue.iter().any(|q| q.id == t.id) {
                if first_added.is_none() {
                    first_added = Some(t.clone());
                }
                self.state.player.queue.push(t.clone());
            }
        }
        first_added
    }

    fn play_next(&mut self) {
        let current_id = self
            .state
            .player
            .current_track
            .as_ref()
            .map(|t| t.id.clone());

        let next_pos = if let Some(ref cur_id) = current_id {
            self.state
                .player
                .queue
                .iter()
                .position(|t| &t.id == cur_id)
                .map(|idx| idx + 1)
                .unwrap_or(0)
        } else {
            0
        };

        if next_pos < self.state.player.queue.len() {
            let next = self.state.player.queue[next_pos].clone();
            if self.state.player.priority_queue_count > 0 {
                self.state.player.priority_queue_count -= 1;
            }
            let remaining_after = self.state.player.queue.len().saturating_sub(next_pos + 1);
            if self.state.settings.auto_mix
                && remaining_after <= 2
                && let Some(ref core) = self.core
            {
                let _ = core.send(ApiCommand::LoadAutoMix {
                    video_id: next.id.clone(),
                    auto_play_first: false,
                });
            }
            self.request_play_track(next);
            return;
        }

        // End of queue: try Auto Mix / Radio first when enabled.
        if self.state.settings.auto_mix {
            let related = self.state.related_tracks.clone();
            if let Some(first_new) = self.append_unique_to_queue(&related) {
                self.request_play_track(first_new);
                return;
            }
            if let Some(cur_id) = current_id
                && let Some(ref core) = self.core
            {
                self.state.set_info("Memuat lagu serupa (Auto Mix)...");
                let _ = core.send(ApiCommand::LoadAutoMix {
                    video_id: cur_id,
                    auto_play_first: true,
                });
                return;
            }
        }

        if let Some(first) = self.state.player.queue.first().cloned() {
            self.request_play_track(first);
        }
    }

    fn play_prev(&mut self) {
        if self.state.player.position_sec > 3.0 {
            self.audio.seek(0.0);
            self.state.player.position_sec = 0.0;
            return;
        }
        if self.state.player.queue.is_empty() {
            return;
        }
        let current_id = self
            .state
            .player
            .current_track
            .as_ref()
            .map(|t| t.id.as_str());
        let prev_idx = current_id
            .and_then(|id| self.state.player.queue.iter().position(|t| t.id == id))
            .map(|idx| {
                if idx == 0 {
                    self.state.player.queue.len() - 1
                } else {
                    idx - 1
                }
            })
            .unwrap_or(0);
        let prev = self.state.player.queue[prev_idx].clone();
        self.request_play_track(prev);
    }

    fn persist_state(&mut self, ctx: &egui::Context) {
        ctx.input(|i| {
            let vp = i.viewport();
            if let Some(rect) = vp.inner_rect {
                self.config
                    .update_size(rect.width().round() as u32, rect.height().round() as u32);
            }
            if let Some(rect) = vp.outer_rect {
                self.config
                    .update_position(rect.min.x.round() as i32, rect.min.y.round() as i32);
            }
        });
        self.config.update_from_settings(&self.state.settings);
        self.config.set_volume_f32(self.state.player.volume);
        self.config.listen_relay_url = self.state.listen.relay_url.trim().to_string();
        self.config.save();

        if let Some(ref track) = self.state.player.current_track {
            let last = LastTrack {
                video_id: track.id.clone(),
                title: track.title.clone(),
                artist: track.artist.clone(),
                time_sec: self.state.player.position_sec.max(0.0) as u32,
            };
            last.save();
        }
    }

    fn shutdown_and_quit(&mut self, ctx: &egui::Context) {
        self.force_quit = true;
        self.listen.leave();
        self.persist_state(ctx);
        self.audio.stop();
        self.discord.clear();
        self.media_keys.set_stopped();
        if let Some(ref core) = self.core {
            core.shutdown();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn poll_core_events(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(ref core) = self.core {
            while let Some(ev) = core.try_recv() {
                events.push(ev);
            }
        }

        for ev in events {
            match ev {
                ApiEvent::HomeLoaded {
                    quick_picks,
                    mixes,
                    personalized,
                } => {
                    if !quick_picks.is_empty() {
                        self.state.quick_picks = quick_picks;
                    }
                    if !mixes.is_empty() {
                        self.state.mixes = mixes;
                    }
                    self.state.home_is_personalized = personalized;
                    self.state.is_loading = false;
                }
                ApiEvent::ExploreLoaded {
                    new_releases,
                    trending_tracks,
                    genres,
                } => {
                    self.state.explore_new_releases = new_releases;
                    self.state.explore_trending = trending_tracks;
                    self.state.explore_genres = genres;
                    self.state.explore_loaded = true;
                    self.state.is_loading = false;
                }
                ApiEvent::GenreLoaded { name, sections } => {
                    self.state.active_genre_name = name;
                    self.state.genre_sections = sections;
                    self.state.is_loading = false;
                }
                ApiEvent::AutoMixLoaded {
                    seed_video_id,
                    tracks,
                    auto_play_first,
                } => {
                    let cur_id = self
                        .state
                        .player
                        .current_track
                        .as_ref()
                        .map(|t| t.id.as_str());
                    let tail_id = self.state.player.queue.last().map(|t| t.id.as_str());
                    if cur_id != Some(seed_video_id.as_str())
                        && tail_id != Some(seed_video_id.as_str())
                    {
                        continue;
                    }
                    self.state.related_tracks = tracks.clone();
                    let remaining = cur_id
                        .and_then(|id| self.state.player.queue.iter().position(|t| t.id == id))
                        .map(|i| self.state.player.queue.len().saturating_sub(i + 1))
                        .unwrap_or(0);
                    if auto_play_first || (self.state.settings.auto_mix && remaining <= 2) {
                        let first_added = self.append_unique_to_queue(&tracks);
                        if auto_play_first && let Some(next) = first_added {
                            self.request_play_track(next);
                        }
                    }
                }
                ApiEvent::SearchLoaded {
                    query: _,
                    tracks,
                    playlists,
                } => {
                    self.state.search_results = tracks;
                    self.state.search_playlists = playlists;
                    self.state.is_loading = false;
                }
                ApiEvent::PlaylistLoaded(detail) => {
                    if !detail.summary.title.trim().is_empty() {
                        self.state.active_playlist_title = detail.summary.title;
                    }
                    self.state.active_playlist_subtitle = detail.summary.subtitle;
                    if detail.thumbnail_url.is_some() {
                        self.state.active_playlist_cover = detail.thumbnail_url;
                    }
                    self.state.playlist_tracks = detail.tracks;
                    self.state.is_loading = false;
                }
                ApiEvent::TrackExtrasLoaded {
                    video_id,
                    lyrics,
                    lyrics_synced,
                    up_next,
                } => {
                    let is_current = self
                        .state
                        .player
                        .current_track
                        .as_ref()
                        .is_some_and(|t| t.id == video_id);
                    if is_current {
                        self.state.player.lyrics = lyrics;
                        self.state.player.lyrics_synced = lyrics_synced;
                        self.state.player.active_lyric_idx = 0;
                        self.state.player.last_scrolled_lyric_idx = None;
                        self.state.related_tracks = up_next.clone();
                        if self.state.settings.auto_mix {
                            if let Some(cur_idx) = self
                                .state
                                .player
                                .queue
                                .iter()
                                .position(|t| t.id == video_id)
                            {
                                let remaining =
                                    self.state.player.queue.len().saturating_sub(cur_idx + 1);
                                if remaining <= 2 {
                                    self.append_unique_to_queue(&up_next);
                                }
                            }
                        } else if !up_next.is_empty() && self.state.player.queue.len() <= 1 {
                            self.append_unique_to_queue(&up_next);
                        }
                    }
                }
                ApiEvent::StreamResolved(stream) => {
                    if self.pending_play_id.as_deref() == Some(stream.video_id.as_str()) {
                        if let Some(ref mut cur) = self.state.player.current_track
                            && cur.id == stream.video_id
                            && stream.duration_sec > 0
                        {
                            cur.duration_sec = stream.duration_sec;
                        }
                        self.audio.play_url(
                            stream.video_id,
                            stream.url,
                            stream.duration_sec,
                            stream.loudness_db,
                        );
                        if let Some(seek_sec) = self.pending_resume_seek.take() {
                            self.audio.seek(seek_sec);
                        }
                        if self.pending_guest_paused {
                            self.pending_guest_paused = false;
                            self.audio.pause();
                        }
                        self.sync_external_presence(true);
                    }
                }
                ApiEvent::ThumbnailLoaded {
                    url,
                    size: _,
                    thumb,
                    evicted_key: _,
                } => {
                    if let Some(ref mut cur) = self.state.player.current_track
                        && cur.thumbnail_url.as_deref() == Some(url.as_str())
                    {
                        cur.accent_rgb = thumb.dominant_rgb;
                    }
                    self.thumbs.insert_rgba(
                        ctx,
                        url,
                        thumb.width as usize,
                        thumb.height as usize,
                        &thumb.rgba,
                    );
                }
                ApiEvent::LibraryLoaded(lib) => {
                    self.state.playlists = lib.playlists;
                    self.state.liked_tracks = lib.liked_tracks;
                    self.state.is_loading = false;
                }
                ApiEvent::AuthUpdated { status, message } => {
                    self.state.is_authenticated = status.logged_in;
                    if status.logged_in {
                        self.state.account_name = status
                            .account_name
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "Akun YouTube Music".into());
                        self.state.account_email = status
                            .account_handle
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(status.method);
                        if let Some(ref core) = self.core {
                            let _ = core.send(ApiCommand::LoadLibrary);
                        }
                    } else {
                        self.state.account_name = "Mode Tamu".into();
                        self.state.account_email = "Belum masuk".into();
                        self.state.home_is_personalized = false;
                        self.state.playlists.clear();
                        self.state.liked_tracks.clear();
                        self.state.playlist_tracks.clear();
                        self.state.active_playlist_title.clear();
                        self.state.active_playlist_subtitle.clear();
                        self.state.active_playlist_cover = None;
                    }
                    if !message.is_empty() {
                        self.state.set_info(message);
                    }
                }
                ApiEvent::SessionBytesUpdated(bytes) => {
                    self.state.session_bytes = bytes;
                }
                ApiEvent::Error(err) => {
                    self.state.is_loading = false;
                    self.state.set_error(err);
                }
            }
        }
    }

    fn poll_audio(&mut self) {
        let cur_id = self
            .state
            .player
            .current_track
            .as_ref()
            .map(|t| t.id.as_str());
        let snap = self.audio.snapshot();
        // Guard against stale snapshots from a previously stopped track.
        let matches_current = snap.track_id.is_some() && snap.track_id.as_deref() == cur_id;
        if !matches_current {
            return;
        }

        let prev_playing = self.state.player.is_playing;
        let prev_dur = self
            .state
            .player
            .current_track
            .as_ref()
            .map(|t| t.duration_sec)
            .unwrap_or(0);

        self.state.player.is_playing = snap.is_playing;
        self.state.player.position_sec = snap.position_sec;
        if snap.duration_sec > 0
            && let Some(ref mut cur) = self.state.player.current_track
        {
            cur.duration_sec = snap.duration_sec;
        }
        if snap.is_playing != prev_playing
            || (snap.duration_sec > 0 && snap.duration_sec != prev_dur)
        {
            self.sync_external_presence(false);
        }

        // Auto-recover mid-song stream interruptions up to 2 times before showing an error.
        if let Some(pos) = snap.interrupted_at_sec {
            if self.stream_recovery_count < 2
                && let Some(track) = self.state.player.current_track.clone()
                && let Some(ref core) = self.core
            {
                self.stream_recovery_count += 1;
                self.pending_play_id = Some(track.id.clone());
                self.pending_resume_seek = Some(pos);
                self.last_audio_error = None;
                self.state
                    .set_info("Koneksi audio terputus — menyambungkan ulang...");
                let _ = core.send(ApiCommand::ResolveStream {
                    video_id: track.id,
                    quality: self.state.settings.audio_quality,
                });
                return;
            }
        } else if snap.is_playing
            && snap.position_sec > 5.0
            && snap.error.is_none()
            && self.pending_resume_seek.is_none()
        {
            self.stream_recovery_count = 0;
        }

        if let Some(ref err) = snap.error
            && self.last_audio_error.as_deref() != Some(err.as_str())
        {
            self.last_audio_error = Some(err.clone());
            self.state.set_error(format!("Audio: {err}"));
        }

        // Update active lyric line from real LRC timestamps (150ms visual lead) or fallback ratio.
        if !self.state.player.lyrics.is_empty() {
            if self.state.player.lyrics_synced {
                let target_t = self.state.player.position_sec + 0.15;
                let idx = self
                    .state
                    .player
                    .lyrics
                    .iter()
                    .enumerate()
                    .rfind(|(_, line)| line.time_sec.is_some_and(|ts| ts <= target_t))
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.state.player.active_lyric_idx = idx;
            } else if let Some(ref cur) = self.state.player.current_track
                && cur.duration_sec > 0
            {
                let frac =
                    (self.state.player.position_sec / cur.duration_sec as f32).clamp(0.0, 0.999);
                let idx = (frac * self.state.player.lyrics.len() as f32) as usize;
                self.state.player.active_lyric_idx = idx.min(self.state.player.lyrics.len() - 1);
            }
        }

        // Auto-advance queue on rising edge of `track_ended`.
        if snap.track_ended && !self.prev_track_ended {
            self.prev_track_ended = true;
            self.play_next();
        } else if !snap.track_ended {
            self.prev_track_ended = false;
        }
    }

    fn poll_tray_and_media_keys(&mut self, ctx: &egui::Context) {
        if let Some(ref tray) = self.tray {
            let tray_actions = tray.poll_actions();
            for act in tray_actions {
                match act {
                    TrayAction::ToggleVisible => {
                        self.window_visible = !self.window_visible;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(self.window_visible));
                        if self.window_visible {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        } else {
                            persist::trim_working_set();
                        }
                    }
                    TrayAction::PlayPause => self.toggle_play_pause(),
                    TrayAction::Next => self.play_next(),
                    TrayAction::Previous => self.play_prev(),
                    TrayAction::SetQuality(q) => {
                        self.state.settings.audio_quality = q;
                        if let Some(ref t) = self.tray {
                            t.set_quality_checked(q);
                        }
                        if let Some(track) = self.state.player.current_track.clone() {
                            let pos = self.state.player.position_sec.max(0.0);
                            self.request_play_track(track);
                            if pos > 1.0 {
                                self.pending_resume_seek = Some(pos);
                            }
                        }
                        self.persist_state(ctx);
                    }
                    TrayAction::Quit => {
                        self.shutdown_and_quit(ctx);
                        return;
                    }
                }
            }
        }

        while let Ok(ev) = self.media_rx.try_recv() {
            match ev {
                MediaKeyEvent::Play => {
                    if self.audio.snapshot().track_id.is_none() {
                        self.toggle_play_pause();
                    } else {
                        self.audio.resume();
                    }
                }
                MediaKeyEvent::Pause => self.audio.pause(),
                MediaKeyEvent::Toggle => self.toggle_play_pause(),
                MediaKeyEvent::Next => self.play_next(),
                MediaKeyEvent::Previous => self.play_prev(),
                MediaKeyEvent::Stop => self.audio.stop(),
                MediaKeyEvent::SeekToSec(sec) => {
                    self.audio.seek(sec as f32);
                    self.state.player.position_sec = sec as f32;
                    self.sync_external_presence(true);
                    self.broadcast_listen_state();
                }
            }
        }
    }

    fn dispatch_ui_actions(&mut self, ctx: &egui::Context, actions: Vec<UiAction>) {
        for act in actions {
            match act {
                UiAction::LoadHome => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::LoadHome);
                    }
                }
                UiAction::LoadExplore => {
                    self.state.is_loading = true;
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::LoadExplore);
                    }
                }
                UiAction::LoadGenre { id, name } => {
                    self.state.active_genre_name = name.clone();
                    self.state.genre_sections.clear();
                    self.state.is_loading = true;
                    self.state.navigate(Screen::Genre);
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::LoadGenre { id, name });
                    }
                }
                UiAction::StartRadio(video_id) => {
                    self.state.settings.auto_mix = true;
                    self.state.player.priority_queue_count = 0;
                    if let Some(cur) = self.state.player.current_track.clone() {
                        self.state.player.queue = vec![cur];
                    } else {
                        self.state.player.queue.clear();
                    }
                    self.state.set_info("Memuat Auto Mix / Radio YouTube Music...");
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::LoadAutoMix {
                            video_id,
                            auto_play_first: false,
                        });
                    }
                    self.persist_state(ctx);
                }
                UiAction::Search { query, filter } => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::Search { query, filter });
                    }
                }
                UiAction::LoadPlaylist(id) => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::LoadPlaylist(id));
                    }
                }
                UiAction::LoadLibrary => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::LoadLibrary);
                    }
                }
                UiAction::PlayTrack(track) => {
                    self.state.player.priority_queue_count = 0;
                    self.request_play_track(track);
                }
                UiAction::PlayNext(track) => {
                    if self.state.player.current_track.is_none() {
                        self.state.player.priority_queue_count = 0;
                        self.request_play_track(track);
                    } else {
                        let title = track.title.clone();
                        enqueue_play_next(&mut self.state.player, track);
                        self.state.set_info(format!("Putar berikutnya: {title}"));
                    }
                }
                UiAction::AddToQueue(track) => {
                    if self.state.player.current_track.is_none() {
                        self.state.player.priority_queue_count = 0;
                        self.request_play_track(track);
                    } else {
                        let title = track.title.clone();
                        if enqueue_add_to_queue(&mut self.state.player, track) {
                            self.state.set_info(format!("Ditambahkan ke antrean: {title}"));
                        } else {
                            self.state.set_info(format!("Sudah ada di antrean: {title}"));
                        }
                    }
                }
                UiAction::RemoveFromQueue(idx) => {
                    remove_from_queue(&mut self.state.player, idx);
                }
                UiAction::TogglePlayPause => self.toggle_play_pause(),
                UiAction::NextTrack => self.play_next(),
                UiAction::PrevTrack => self.play_prev(),
                UiAction::Seek(sec) => {
                    self.audio.seek(sec);
                    self.state.player.position_sec = sec;
                    self.sync_external_presence(true);
                    self.broadcast_listen_state();
                }
                UiAction::SetVolume(vol) => {
                    let clamped = audio::clamp_volume(vol);
                    self.state.player.volume = clamped;
                    self.config.set_volume_f32(clamped);
                    self.audio.set_volume(clamped);
                }
                UiAction::SetQuality(q) => {
                    if let Some(ref tray) = self.tray {
                        tray.set_quality_checked(q);
                    }
                    if let Some(track) = self.state.player.current_track.clone() {
                        let pos = self.state.player.position_sec.max(0.0);
                        self.request_play_track(track);
                        if pos > 1.0 {
                            self.pending_resume_seek = Some(pos);
                        }
                    }
                    self.persist_state(ctx);
                }
                UiAction::SetDiscordRpc(enabled) => {
                    self.discord.set_enabled(enabled);
                    self.last_presence_key = None;
                    self.sync_external_presence(true);
                    self.persist_state(ctx);
                }
                UiAction::ListenRelayUrlChanged(url) => {
                    self.state.listen.relay_url = url;
                    self.persist_state(ctx);
                }
                UiAction::ListenRelayHostStart => {
                    let name = if self.state.is_authenticated {
                        self.state.account_name.clone()
                    } else {
                        "Host".to_string()
                    };
                    let relay_url = self.state.listen.relay_url.clone();
                    match self.listen.start_host_relay(&relay_url, name) {
                        Ok(()) => {
                            self.persist_state(ctx);
                            self.state.listen.status_msg =
                                Some("Membuat room online di relay...".into());
                        }
                        Err(err) => {
                            self.state.listen.status_msg = Some(err.clone());
                            self.state.set_error(format!("Listen Together: {err}"));
                        }
                    }
                }
                UiAction::ListenRelayJoin(code) => {
                    let name = if self.state.is_authenticated {
                        self.state.account_name.clone()
                    } else {
                        "Pendengar".to_string()
                    };
                    let relay_url = self.state.listen.relay_url.clone();
                    match self.listen.join_relay(&relay_url, &code, name) {
                        Ok(()) => {
                            self.persist_state(ctx);
                            self.state.listen.status_msg =
                                Some("Menghubungkan ke room online...".into());
                        }
                        Err(err) => {
                            self.state.listen.status_msg = Some(err.clone());
                            self.state.set_error(format!("Listen Together: {err}"));
                        }
                    }
                }
                UiAction::ListenHostStart => {
                    let name = if self.state.is_authenticated {
                        self.state.account_name.clone()
                    } else {
                        "Host".to_string()
                    };
                    let port = if self.state.listen.port == 0 {
                        listen::DEFAULT_LISTEN_PORT
                    } else {
                        self.state.listen.port
                    };
                    self.listen.start_host(port, name);
                    self.state.listen.status_msg = Some("Memulai room host...".into());
                }
                UiAction::ListenJoin(invite) => {
                    let name = if self.state.is_authenticated {
                        self.state.account_name.clone()
                    } else {
                        "Pendengar".to_string()
                    };
                    match self.listen.join(&invite, name) {
                        Ok(()) => {
                            self.state.listen.status_msg = Some("Menghubungkan ke host...".into());
                        }
                        Err(err) => {
                            self.state.listen.status_msg = Some(err.clone());
                            self.state.set_error(format!("Listen Together: {err}"));
                        }
                    }
                }
                UiAction::ListenLeave => {
                    self.listen.leave();
                    self.state.listen.role = ListenRole::Off;
                    self.state.listen.room_code.clear();
                    self.state.listen.invite_text.clear();
                    self.state.listen.members.clear();
                    self.pending_guest_paused = false;
                    self.state.listen.status_msg = Some("Keluar dari room.".into());
                }
                UiAction::ClearCache => {
                    self.thumbs.clear();
                    self.state.settings.cache_used_mb = 0.0;
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::ClearThumbCache);
                    }
                    persist::trim_working_set();
                    self.state.set_info("Cache thumbnail dibersihkan.");
                }
                UiAction::SaveCookie(cookie) => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::SetCookie(cookie));
                    }
                }
                UiAction::Logout => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::Logout);
                    }
                }
                UiAction::RequestThumb { url, large } => {
                    if let Some(ref core) = self.core {
                        let _ = core.send(ApiCommand::FetchThumbnail {
                            url,
                            size: if large {
                                ThumbSize::Large
                            } else {
                                ThumbSize::Small
                            },
                        });
                    }
                }
                UiAction::SettingsChanged => {
                    self.audio
                        .set_normalize_volume(self.state.settings.normalize_volume);
                    self.persist_state(ctx);
                }
                UiAction::CloseWindow => {
                    if self.state.settings.close_to_tray && self.tray.is_some() {
                        self.persist_state(ctx);
                        self.window_visible = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                        persist::trim_working_set();
                    } else {
                        self.shutdown_and_quit(ctx);
                    }
                }
            }
        }
    }

    fn sync_external_presence(&mut self, force: bool) {
        let Some(ref track) = self.state.player.current_track else {
            return;
        };
        let playing = self.state.player.is_playing;

        // Sync SMTC metadata & playback state
        if force || self.last_smtc_track_id.as_deref() != Some(track.id.as_str()) {
            self.last_smtc_track_id = Some(track.id.clone());
            self.media_keys.update_metadata(
                &track.title,
                &track.artist,
                if track.album.is_empty() {
                    None
                } else {
                    Some(track.album.as_str())
                },
                track.thumbnail_url.as_deref(),
                if track.duration_sec > 0 {
                    Some(track.duration_sec)
                } else {
                    None
                },
            );
        }
        if force || self.last_smtc_playing != Some(playing) {
            self.last_smtc_playing = Some(playing);
            self.media_keys
                .set_playback(playing, Some(self.state.player.position_sec));
        }

        // Sync Discord Rich Presence (internally debounced & converges onto latest track)
        let key = (track.id.clone(), playing);
        if force || self.last_presence_key.as_ref() != Some(&key) {
            self.last_presence_key = Some(key);
        }
        self.discord.update_track(
            &track.id,
            &track.title,
            &track.artist,
            track.thumbnail_url.as_deref(),
            playing,
            self.state.player.position_sec,
            track.duration_sec,
        );
    }

    fn poll_periodic_metrics(&mut self) {
        if self.last_metrics_poll.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_metrics_poll = Instant::now();
        self.state.ram_mb_display = persist::current_process_ram_mb();
        let bytes = self.session_bytes.load(Ordering::Relaxed);
        self.state.session_bytes = bytes;
        if let Some(ref tray) = self.tray {
            tray.set_session_usage(&format_bytes(bytes));
        }
        self.sync_external_presence(false);
        self.discord.flush_if_due();
    }
}

impl eframe::App for YtmNativeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Intercept OS window close button when close-to-tray is enabled.
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.force_quit && self.state.settings.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.persist_state(&ctx);
                self.window_visible = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                persist::trim_working_set();
            } else {
                self.listen.leave();
                self.persist_state(&ctx);
                self.audio.stop();
                self.discord.clear();
                self.media_keys.set_stopped();
                if let Some(ref core) = self.core {
                    core.shutdown();
                }
            }
        }

        self.poll_core_events(&ctx);
        self.poll_audio();
        self.poll_listen();
        self.discord.flush_if_due();
        self.poll_tray_and_media_keys(&ctx);
        self.poll_periodic_metrics();

        let mut actions = Vec::new();
        ui::render_app(ui, &mut self.state, &mut self.thumbs, &mut actions);
        self.dispatch_ui_actions(&ctx, actions);

        // Keep background polling responsive without burning CPU.
        let interval = if self.state.player.is_playing {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(250)
        };
        ctx.request_repaint_after(interval);
    }
}

fn extract_hwnd(cc: &eframe::CreationContext<'_>) -> Option<*mut c_void> {
    let handle = cc.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as *mut c_void),
        _ => None,
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("ytm-rust");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("crash.log");

        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let entry = format!("[{secs}] thread={thread_name} location={location} panic={msg}\n");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = f.write_all(entry.as_bytes());
        }
    }));
}

fn enqueue_play_next(player: &mut crate::model::PlayerState, track: Track) {
    let Some(cur_id) = player.current_track.as_ref().map(|t| t.id.clone()) else {
        player.queue = vec![track.clone()];
        player.current_track = Some(track);
        player.priority_queue_count = 0;
        return;
    };
    if track.id == cur_id {
        return;
    }
    let cur_idx = match player.queue.iter().position(|t| t.id == cur_id) {
        Some(idx) => idx,
        None => {
            if let Some(cur) = player.current_track.clone() {
                player.queue.insert(0, cur);
            }
            0
        }
    };

    let mut insert_at = (cur_idx + 1 + player.priority_queue_count).min(player.queue.len());
    if let Some(existing_idx) = player
        .queue
        .iter()
        .enumerate()
        .skip(cur_idx + 1)
        .find(|(_, t)| t.id == track.id)
        .map(|(i, _)| i)
    {
        player.queue.remove(existing_idx);
        if existing_idx < insert_at {
            insert_at -= 1;
            player.priority_queue_count = player.priority_queue_count.saturating_sub(1);
        }
    }
    player.queue.insert(insert_at, track);
    player.priority_queue_count += 1;
}

fn enqueue_add_to_queue(player: &mut crate::model::PlayerState, track: Track) -> bool {
    if player.queue.iter().any(|t| t.id == track.id) {
        return false;
    }
    if player.queue.len() >= 100 {
        return false;
    }
    player.queue.push(track);
    true
}

fn remove_from_queue(player: &mut crate::model::PlayerState, idx: usize) {
    if idx >= player.queue.len() {
        return;
    }
    let cur_id = player.current_track.as_ref().map(|t| t.id.as_str());
    if cur_id == Some(player.queue[idx].id.as_str()) {
        return;
    }
    let cur_idx = cur_id.and_then(|id| player.queue.iter().position(|t| t.id == id));
    player.queue.remove(idx);
    if let Some(ci) = cur_idx
        && idx > ci
        && idx <= ci + player.priority_queue_count
    {
        player.priority_queue_count = player.priority_queue_count.saturating_sub(1);
    }
}

fn main() -> eframe::Result<()> {
    install_panic_hook();

    // Single-instance guard: exit cleanly if another YTM-rust instance is already running.
    let _instance_guard = match InstanceGuard::acquire() {
        Some(guard) => guard,
        None => return Ok(()),
    };

    let config = PersistedConfig::load();
    let icon = egui::IconData {
        rgba: ICON_32_RGBA.to_vec(),
        width: 32,
        height: 32,
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("YTM-rust")
        .with_decorations(false)
        .with_resizable(true)
        .with_inner_size([config.width as f32, config.height as f32])
        .with_min_inner_size([900.0, 600.0])
        .with_icon(Arc::new(icon));

    if let (Some(x), Some(y)) = (config.x, config.y) {
        viewport = viewport.with_position([x as f32, y as f32]);
    }

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "YTM-rust",
        options,
        Box::new(move |cc| Ok(Box::new(YtmNativeApp::new(cc, config)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PlayerState;

    fn mk_track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            album: String::new(),
            duration_sec: 180,
            plays_label: String::new(),
            accent_rgb: [0, 0, 0],
            accent_rgb_2: [0, 0, 0],
            thumbnail_url: None,
        }
    }

    #[test]
    fn play_next_inserts_in_order_before_mix_and_dedups() {
        let cur = mk_track("cur");
        let mix1 = mk_track("mix1");
        let mix2 = mk_track("mix2");
        let mut player = PlayerState {
            current_track: Some(cur.clone()),
            is_playing: true,
            position_sec: 0.0,
            volume: 0.72,
            queue: vec![cur, mix1, mix2],
            priority_queue_count: 0,
            lyrics: Vec::new(),
            lyrics_synced: false,
            active_lyric_idx: 0,
            last_scrolled_lyric_idx: None,
        };

        enqueue_play_next(&mut player, mk_track("p1"));
        enqueue_play_next(&mut player, mk_track("p2"));
        // Re-adding mix1 as Play Next moves it into priority slot after p2.
        enqueue_play_next(&mut player, mk_track("mix1"));

        let ids: Vec<&str> = player.queue.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["cur", "p1", "p2", "mix1", "mix2"]);
        assert_eq!(player.priority_queue_count, 3);

        // Removing p1 decrements priority_queue_count.
        remove_from_queue(&mut player, 1);
        let ids_after: Vec<&str> = player.queue.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids_after, vec!["cur", "p2", "mix1", "mix2"]);
        assert_eq!(player.priority_queue_count, 2);

        // Cannot remove currently playing track at index 0.
        remove_from_queue(&mut player, 0);
        assert_eq!(player.queue[0].id, "cur");
    }
}
