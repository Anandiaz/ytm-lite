//! YouTube Music API data layer powered by `rustypipe`.
//!
//! Runs on a dedicated background OS thread with a single-threaded Tokio
//! `current_thread` runtime (no multi-thread worker pool) to minimize RAM.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender};
use rustypipe::client::RustyPipe;
use rustypipe::model::{
    AlbumItem, AudioCodec, AudioFormat, AudioStream, MusicItem, MusicPlaylistItem, Thumbnail,
    TrackItem,
};

use crate::model::{
    AudioQuality, GenreChip, GenreSection, LyricLine, MixCard, PlaylistSummary, SearchFilter, Track,
};
use crate::thumbs::{self, DecodedThumb, ThumbCache, ThumbSize};

const YTM_ORIGIN: &str = "https://music.youtube.com";
const WEB_REMIX_CLIENT_VERSION: &str = "1.20260707.12.00";
const WEB_REMIX_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

const VISIONOS_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const SW_JS_DATA_URL: &str = "https://www.youtube.com/sw.js_data";
const VISIONOS_CLIENT_NAME: &str = "VISIONOS";
const VISIONOS_CLIENT_ID: &str = "101";
const VISIONOS_CLIENT_VERSION: &str = "1.02";
const VISIONOS_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

#[derive(Debug, Clone, PartialEq, Eq)]
struct VisionAudioFormat {
    #[allow(dead_code)]
    itag: u32,
    url: String,
    mime: String,
    bitrate_bps: u32,
    size_bytes: u64,
    is_m4a: bool,
    is_opus: bool,
    is_he_aac: bool,
}

/// Resolved direct audio stream URL and metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStream {
    pub video_id: String,
    pub url: String,
    pub bitrate_bps: u32,
    pub mime: String,
    pub is_m4a: bool,
    pub duration_sec: u32,
    pub size_bytes: u64,
    pub loudness_db: Option<f32>,
}

/// Full playlist or album payload returned by `ApiCommand::LoadPlaylist`.
#[derive(Debug, Clone)]
pub struct PlaylistDetail {
    pub summary: PlaylistSummary,
    pub tracks: Vec<Track>,
    pub thumbnail_url: Option<String>,
}

/// Authenticated user library payload.
#[derive(Debug, Clone, Default)]
pub struct LibraryData {
    pub playlists: Vec<PlaylistSummary>,
    pub liked_tracks: Vec<Track>,
}

/// Current authentication state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthStatus {
    pub logged_in: bool,
    pub method: String,
    pub account_name: Option<String>,
    pub account_handle: Option<String>,
}

/// Commands sent from UI thread -> Core API threads.
#[derive(Debug, Clone)]
pub enum ApiCommand {
    LoadHome,
    LoadExplore,
    LoadGenre { id: String, name: String },
    LoadAutoMix { video_id: String, auto_play_first: bool },
    Search { query: String, filter: SearchFilter },
    LoadPlaylist(String),
    LoadTrackExtras {
        video_id: String,
        title: String,
        artist: String,
        duration_sec: u32,
    },
    ResolveStream { video_id: String, quality: AudioQuality },
    FetchThumbnail { url: String, size: ThumbSize },
    LoadLibrary,
    SetCookie(String),
    Logout,
    CheckAuth,
    ClearThumbCache,
    Shutdown,
}

/// Events sent from Core API threads -> UI thread.
#[derive(Debug, Clone)]
pub enum ApiEvent {
    HomeLoaded {
        quick_picks: Vec<Track>,
        mixes: Vec<MixCard>,
        personalized: bool,
    },
    ExploreLoaded {
        new_releases: Vec<MixCard>,
        trending_tracks: Vec<Track>,
        genres: Vec<GenreChip>,
    },
    GenreLoaded {
        name: String,
        sections: Vec<GenreSection>,
    },
    AutoMixLoaded {
        #[allow(dead_code)]
        seed_video_id: String,
        tracks: Vec<Track>,
        auto_play_first: bool,
    },
    SearchLoaded {
        #[allow(dead_code)]
        query: String,
        tracks: Vec<Track>,
        #[allow(dead_code)]
        playlists: Vec<MixCard>,
    },
    PlaylistLoaded(PlaylistDetail),
    TrackExtrasLoaded {
        video_id: String,
        lyrics: Vec<LyricLine>,
        lyrics_synced: bool,
        up_next: Vec<Track>,
    },
    StreamResolved(ResolvedStream),
    ThumbnailLoaded {
        url: String,
        #[allow(dead_code)]
        size: ThumbSize,
        thumb: DecodedThumb,
        #[allow(dead_code)]
        evicted_key: Option<String>,
    },
    LibraryLoaded(LibraryData),
    AuthUpdated {
        status: AuthStatus,
        message: String,
    },
    SessionBytesUpdated(u64),
    Error(String),
}

/// Handle to the decoupled background Core API threads:
/// - `ytm-core`: metadata, home, explore, search, playlists, radio, auth
/// - `ytm-stream`: dedicated low-latency stream resolution (pre-warmed `visitor_data`)
/// - `ytm-thumb`: dedicated thumbnail downloads & bounded LRU cache
pub struct CoreHandle {
    pub cmd_tx: Sender<ApiCommand>,
    stream_tx: Sender<ApiCommand>,
    thumb_tx: Sender<ApiCommand>,
    pub evt_rx: Receiver<ApiEvent>,
    #[allow(dead_code)]
    session_bytes: Arc<AtomicU64>,
}

impl CoreHandle {
    /// Spawn the background core, stream-resolver, and thumbnail worker threads.
    pub fn spawn(session_bytes: Arc<AtomicU64>) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<ApiCommand>();
        let (stream_tx, stream_rx) = crossbeam_channel::unbounded::<ApiCommand>();
        let (thumb_tx, thumb_rx) = crossbeam_channel::unbounded::<ApiCommand>();
        let (evt_tx, evt_rx) = crossbeam_channel::unbounded::<ApiEvent>();

        let evt_core = evt_tx.clone();
        thread::Builder::new()
            .name("ytm-core".into())
            .spawn(move || {
                run_core_thread(cmd_rx, evt_core);
            })
            .map_err(|e| format!("failed to spawn ytm-core thread: {e}"))?;

        let evt_stream = evt_tx.clone();
        thread::Builder::new()
            .name("ytm-stream".into())
            .spawn(move || {
                run_stream_thread(stream_rx, evt_stream);
            })
            .map_err(|e| format!("failed to spawn ytm-stream thread: {e}"))?;

        let bytes_for_thumb = Arc::clone(&session_bytes);
        thread::Builder::new()
            .name("ytm-thumb".into())
            .spawn(move || {
                run_thumb_thread(thumb_rx, evt_tx, bytes_for_thumb);
            })
            .map_err(|e| format!("failed to spawn ytm-thumb thread: {e}"))?;

        Ok(Self {
            cmd_tx,
            stream_tx,
            thumb_tx,
            evt_rx,
            session_bytes,
        })
    }

    pub fn send(&self, cmd: ApiCommand) -> Result<(), String> {
        match cmd {
            ApiCommand::ResolveStream { .. } => self
                .stream_tx
                .send(cmd)
                .map_err(|e| format!("stream channel closed: {e}")),
            ApiCommand::FetchThumbnail { .. } | ApiCommand::ClearThumbCache => self
                .thumb_tx
                .send(cmd)
                .map_err(|e| format!("thumb channel closed: {e}")),
            ApiCommand::Shutdown => {
                let _ = self.cmd_tx.send(ApiCommand::Shutdown);
                let _ = self.stream_tx.send(ApiCommand::Shutdown);
                let _ = self.thumb_tx.send(ApiCommand::Shutdown);
                Ok(())
            }
            other => self
                .cmd_tx
                .send(other)
                .map_err(|e| format!("core channel closed: {e}")),
        }
    }

    pub fn try_recv(&self) -> Option<ApiEvent> {
        self.evt_rx.try_recv().ok()
    }

    #[allow(dead_code)]
    pub fn session_bytes(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.session_bytes)
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(ApiCommand::Shutdown);
        let _ = self.stream_tx.send(ApiCommand::Shutdown);
        let _ = self.thumb_tx.send(ApiCommand::Shutdown);
    }
}

/// Directory where `rustypipe` persists cache and auth tokens/cookies.
pub fn rustypipe_storage_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ytm-rust").join("rustypipe")
}

fn run_stream_thread(cmd_rx: Receiver<ApiCommand>, evt_tx: Sender<ApiEvent>) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };

    let http = {
        let _guard = rt.enter();
        reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    };

    // Lazy-init RustyPipe only if the fast VISIONOS resolver fails twice (saves RAM at idle).
    let mut rp: Option<RustyPipe> = None;

    // Pre-warm `visitor_data` once on startup so the first Play click is fast.
    let mut visitor_data: Option<String> = rt.block_on(fetch_visitor_data(&http));

    while let Ok(cmd) = cmd_rx.recv() {
        let mut latest = match cmd {
            ApiCommand::Shutdown => break,
            ApiCommand::ResolveStream { video_id, quality } => (video_id, quality),
            _ => continue,
        };

        // Coalesce stale clicks so only the latest requested track is resolved.
        while let Ok(next_cmd) = cmd_rx.try_recv() {
            match next_cmd {
                ApiCommand::Shutdown => return,
                ApiCommand::ResolveStream { video_id, quality } => {
                    latest = (video_id, quality);
                }
                _ => {}
            }
        }

        let (video_id, quality) = latest;
        if let Ok(resolved) =
            rt.block_on(resolve_stream_visionos(&http, &mut visitor_data, &video_id, quality))
        {
            let _ = evt_tx.send(ApiEvent::StreamResolved(resolved));
            continue;
        }

        // Refresh visitor_data once and retry VISIONOS before falling back to rustypipe.
        visitor_data = rt.block_on(fetch_visitor_data(&http));
        if let Ok(resolved) =
            rt.block_on(resolve_stream_visionos(&http, &mut visitor_data, &video_id, quality))
        {
            let _ = evt_tx.send(ApiEvent::StreamResolved(resolved));
            continue;
        }

        if rp.is_none() {
            rp = RustyPipe::builder()
                .storage_dir(rustypipe_storage_dir())
                .no_reporter()
                .timeout(Duration::from_secs(15))
                .build()
                .ok();
        }

        if let Some(ref rp_client) = rp {
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rt.block_on(handle_resolve_stream_fallback(
                    rp_client,
                    &video_id,
                    quality,
                    &evt_tx,
                ));
            }))
            .is_err();
            if panicked {
                let _ = evt_tx.send(ApiEvent::Error(format!(
                    "Gagal mengambil stream audio ({video_id}): gangguan koneksi YouTube"
                )));
            }
        } else {
            let _ = evt_tx.send(ApiEvent::Error(format!(
                "Gagal mengambil stream audio ({video_id})"
            )));
        }
    }
}

fn run_thumb_thread(
    cmd_rx: Receiver<ApiCommand>,
    evt_tx: Sender<ApiEvent>,
    session_bytes: Arc<AtomicU64>,
) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };

    let http = {
        let _guard = rt.enter();
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    };

    let mut thumb_cache = ThumbCache::with_default_capacity();
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            ApiCommand::Shutdown => break,
            ApiCommand::ClearThumbCache => {
                thumb_cache.clear();
            }
            ApiCommand::FetchThumbnail { url, size } => {
                rt.block_on(handle_fetch_thumbnail(
                    &http,
                    &mut thumb_cache,
                    &url,
                    size,
                    &session_bytes,
                    &evt_tx,
                ));
            }
            _ => {}
        }
    }
}

fn run_core_thread(cmd_rx: Receiver<ApiCommand>, evt_tx: Sender<ApiEvent>) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = evt_tx.send(ApiEvent::Error(format!(
                "Gagal membuat tokio runtime: {e}"
            )));
            return;
        }
    };

    let storage_dir = rustypipe_storage_dir();
    let _ = std::fs::create_dir_all(&storage_dir);

    let rp = match RustyPipe::builder()
        .storage_dir(&storage_dir)
        .no_reporter()
        .timeout(Duration::from_secs(20))
        .build()
    {
        Ok(rp) => rp,
        Err(e) => {
            let _ = evt_tx.send(ApiEvent::Error(format!(
                "Gagal inisialisasi RustyPipe: {e}"
            )));
            return;
        }
    };

    let http = {
        let _guard = rt.enter();
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    };

    while let Ok(cmd) = cmd_rx.recv() {
        if matches!(cmd, ApiCommand::Shutdown) {
            break;
        }
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match cmd {
            ApiCommand::Shutdown => {}
            ApiCommand::LoadHome => {
                rt.block_on(handle_load_home(&http, &rp, &evt_tx));
            }
            ApiCommand::LoadExplore => {
                rt.block_on(handle_load_explore(&rp, &evt_tx));
            }
            ApiCommand::LoadGenre { id, name } => {
                rt.block_on(handle_load_genre(&rp, &id, &name, &evt_tx));
            }
            ApiCommand::LoadAutoMix {
                video_id,
                auto_play_first,
            } => {
                rt.block_on(handle_load_auto_mix(&rp, &video_id, auto_play_first, &evt_tx));
            }
            ApiCommand::Search { query, filter } => {
                rt.block_on(handle_search(&rp, &query, filter, &evt_tx));
            }
            ApiCommand::LoadPlaylist(id) => {
                rt.block_on(handle_load_playlist(&rp, &id, &evt_tx));
            }
            ApiCommand::LoadTrackExtras {
                video_id,
                title,
                artist,
                duration_sec,
            } => {
                rt.block_on(handle_load_track_extras(
                    &http,
                    &rp,
                    &video_id,
                    &title,
                    &artist,
                    duration_sec,
                    &evt_tx,
                ));
            }
            ApiCommand::LoadLibrary => {
                rt.block_on(handle_load_library(&rp, &evt_tx));
            }
            ApiCommand::SetCookie(raw) => {
                rt.block_on(handle_set_cookie(&http, &rp, &raw, &evt_tx));
            }
            ApiCommand::Logout => {
                rt.block_on(handle_logout(&http, &rp, &evt_tx));
            }
            ApiCommand::CheckAuth => {
                rt.block_on(handle_check_auth(&http, &rp, &evt_tx));
            }
            ApiCommand::ResolveStream { .. }
            | ApiCommand::FetchThumbnail { .. }
            | ApiCommand::ClearThumbCache => {}
        }))
        .is_err();
        if panicked {
            let _ = evt_tx.send(ApiEvent::Error(
                "Terjadi gangguan koneksi YouTube Music, silakan coba lagi.".into(),
            ));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedAuthCookie {
    cookie: String,
    session_index: Option<String>,
    channel_syncid: Option<String>,
}

fn parse_saved_auth_cookie(raw: &str) -> Option<SavedAuthCookie> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    let auth = val.get("auth_cookie")?;
    let cookie = auth.get("cookie")?.as_str()?.trim();
    if cookie.is_empty() {
        return None;
    }
    let session_index = auth.get("session_index").and_then(|v| {
        v.as_str()
            .map(str::to_owned)
            .or_else(|| v.as_u64().map(|n| n.to_string()))
    });
    // Only secondary/brand channels set `channel_syncid` -> `X-Goog-PageId`.
    // Never send `user_syncid` as `X-Goog-PageId` (breaks primary accounts).
    let channel_syncid = auth
        .get("channel_syncid")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(SavedAuthCookie {
        cookie: cookie.to_owned(),
        session_index,
        channel_syncid,
    })
}

fn load_saved_auth_cookie() -> Option<SavedAuthCookie> {
    let path = rustypipe_storage_dir().join("rustypipe_cache.json");
    let raw = std::fs::read_to_string(path).ok()?;
    parse_saved_auth_cookie(&raw)
}

/// Pure-Rust FIPS 180-4 SHA-1 returning lowercase hex digest (zero extra crates).
fn sha1_hex(data: &[u8]) -> String {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.as_chunks::<64>().0 {
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let j = i * 4;
            *slot = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

fn build_sapisidhash(cookie: &str, origin: &str, unix_ts: u64) -> Option<String> {
    let sapisid = cookie.split(';').find_map(|part| {
        let trimmed = part.trim();
        trimmed
            .strip_prefix("SAPISID=")
            .or_else(|| trimmed.strip_prefix("__Secure-3PAPISID="))
            .filter(|v| !v.is_empty())
    })?;
    let input = format!("{unix_ts} {sapisid} {origin}");
    let digest = sha1_hex(input.as_bytes());
    Some(format!("SAPISIDHASH {unix_ts}_{digest}"))
}

fn web_remix_context() -> serde_json::Value {
    serde_json::json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": WEB_REMIX_CLIENT_VERSION,
            "hl": "id",
            "gl": "ID",
        }
    })
}

async fn post_ytm_authenticated(
    http: &reqwest::Client,
    auth: &SavedAuthCookie,
    endpoint: &str,
    body: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let url = format!("{YTM_ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false");
    let payload =
        serde_json::to_vec(body).map_err(|e| format!("YTM JSON serialize failed: {e}"))?;

    let mut req = http
        .post(&url)
        .header(reqwest::header::USER_AGENT, WEB_REMIX_USER_AGENT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ORIGIN, YTM_ORIGIN)
        .header(reqwest::header::REFERER, format!("{YTM_ORIGIN}/"))
        .header("X-Origin", YTM_ORIGIN)
        .header(reqwest::header::COOKIE, &auth.cookie)
        .header("X-YouTube-Client-Name", "67")
        .header("X-YouTube-Client-Version", WEB_REMIX_CLIENT_VERSION);

    if let Some(auth_hdr) = build_sapisidhash(&auth.cookie, YTM_ORIGIN, ts) {
        req = req.header(reqwest::header::AUTHORIZATION, auth_hdr);
    }
    if let Some(ref idx) = auth.session_index {
        req = req.header("X-Goog-AuthUser", idx);
    }
    if let Some(ref page_id) = auth.channel_syncid {
        req = req.header("X-Goog-PageId", page_id);
    }

    let resp = req
        .body(payload)
        .send()
        .await
        .map_err(|e| format!("YTM request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("YTM HTTP {}", resp.status()));
    }
    let raw = resp
        .bytes()
        .await
        .map_err(|e| format!("YTM body read failed: {e}"))?;
    serde_json::from_slice(&raw).map_err(|e| format!("YTM JSON parse failed: {e}"))
}

fn extract_yt_text(val: &serde_json::Value) -> String {
    if let Some(simple) = val.get("simpleText").and_then(|v| v.as_str()) {
        return simple.trim().to_owned();
    }
    if let Some(runs) = val.get("runs").and_then(|v| v.as_array()) {
        let joined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
            .collect();
        return joined.trim().to_owned();
    }
    String::new()
}

fn extract_yt_thumb(val: &serde_json::Value, size: ThumbSize) -> Option<String> {
    let arr = val
        .get("musicThumbnailRenderer")
        .or_else(|| val.get("thumbnailRenderer").and_then(|t| t.get("musicThumbnailRenderer")))
        .and_then(|r| r.get("thumbnail"))
        .and_then(|t| t.get("thumbnails"))
        .and_then(|t| t.as_array())?;
    let target = i64::from(size.max_dim());
    let best = arr
        .iter()
        .filter_map(|item| {
            let url = item.get("url").and_then(|u| u.as_str())?;
            let w = item.get("width").and_then(|x| x.as_i64()).unwrap_or(0);
            Some((url, (w - target).abs()))
        })
        .min_by_key(|(_, diff)| *diff)?;
    Some(thumbs::optimize_thumbnail_url(best.0, size))
}

fn find_json_key<'a>(val: &'a serde_json::Value, target: &str) -> Option<&'a serde_json::Value> {
    match val {
        serde_json::Value::Object(map) => {
            if let Some(found) = map.get(target) {
                return Some(found);
            }
            for child in map.values() {
                if let Some(found) = find_json_key(child, target) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_json_key(child, target) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn parse_account_profile(json: &serde_json::Value) -> Option<(String, Option<String>)> {
    let header = find_json_key(json, "activeAccountHeaderRenderer")?;
    let name = header
        .get("accountName")
        .map(extract_yt_text)
        .filter(|s| !s.is_empty())?;
    let handle = header
        .get("channelHandle")
        .map(extract_yt_text)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            header
                .get("email")
                .map(extract_yt_text)
                .filter(|s| !s.is_empty())
        });
    Some((name, handle))
}

async fn fetch_account_profile(
    http: &reqwest::Client,
    auth: &SavedAuthCookie,
) -> Option<(String, Option<String>)> {
    let body = serde_json::json!({ "context": web_remix_context() });
    let val = post_ytm_authenticated(http, auth, "account/account_menu", &body)
        .await
        .ok()?;
    parse_account_profile(&val)
}

fn collect_home_renderers(
    val: &serde_json::Value,
    quick_picks: &mut Vec<Track>,
    mixes: &mut Vec<MixCard>,
    seen_tracks: &mut HashSet<String>,
    seen_mixes: &mut HashSet<String>,
) {
    match val {
        serde_json::Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer")
                && quick_picks.len() < 16
                && let Some(track) = parse_responsive_track(item)
                && seen_tracks.insert(track.id.clone())
            {
                quick_picks.push(track);
                return;
            }
            if let Some(item) = map.get("musicTwoRowItemRenderer")
                && mixes.len() < 12
                && let Some(card) = parse_two_row_mix(item)
                && seen_mixes.insert(card.id.clone())
            {
                mixes.push(card);
                return;
            }
            for child in map.values() {
                if quick_picks.len() >= 16 && mixes.len() >= 12 {
                    return;
                }
                collect_home_renderers(child, quick_picks, mixes, seen_tracks, seen_mixes);
            }
        }
        serde_json::Value::Array(arr) => {
            for child in arr {
                if quick_picks.len() >= 16 && mixes.len() >= 12 {
                    return;
                }
                collect_home_renderers(child, quick_picks, mixes, seen_tracks, seen_mixes);
            }
        }
        _ => {}
    }
}

fn parse_responsive_track(item: &serde_json::Value) -> Option<Track> {
    let video_id = item
        .get("playlistItemData")
        .and_then(|d| d.get("videoId"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            find_json_key(item, "watchEndpoint")
                .and_then(|w| w.get("videoId"))
                .and_then(|v| v.as_str())
        })?;
    if video_id.is_empty() {
        return None;
    }

    let cols = item.get("flexColumns").and_then(|c| c.as_array())?;
    let title = cols
        .first()
        .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|r| r.get("text"))
        .map(extract_yt_text)
        .filter(|s| !s.is_empty())?;

    let meta_text = cols
        .get(1)
        .and_then(|c| c.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|r| r.get("text"))
        .map(extract_yt_text)
        .unwrap_or_default();
    let mut parts = meta_text.split('•').map(str::trim).filter(|s| !s.is_empty());
    let artist = parts.next().unwrap_or("YouTube Music").to_owned();
    let plays_label = parts.next().unwrap_or_default().to_owned();

    let (accent_rgb, accent_rgb_2) = deterministic_accent(video_id);
    let thumbnail_url = item
        .get("thumbnail")
        .and_then(|t| extract_yt_thumb(t, ThumbSize::Small));

    Some(Track {
        id: video_id.to_owned(),
        title,
        artist,
        album: String::new(),
        duration_sec: 0,
        plays_label,
        accent_rgb,
        accent_rgb_2,
        thumbnail_url,
    })
}

fn parse_two_row_mix(item: &serde_json::Value) -> Option<MixCard> {
    let nav = item.get("navigationEndpoint")?;
    let id = nav
        .get("browseEndpoint")
        .and_then(|b| b.get("browseId"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            nav.get("watchPlaylistEndpoint")
                .and_then(|w| w.get("playlistId"))
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            nav.get("watchEndpoint")
                .and_then(|w| w.get("playlistId"))
                .and_then(|v| v.as_str())
        })?;
    if id.is_empty() || id.starts_with("UC") {
        return None;
    }

    let title = item
        .get("title")
        .map(extract_yt_text)
        .filter(|s| !s.is_empty())?;
    let subtitle = item
        .get("subtitle")
        .map(extract_yt_text)
        .unwrap_or_default();
    let (accent_rgb, accent_rgb_2) = deterministic_accent(id);
    let thumbnail_url = item
        .get("thumbnailRenderer")
        .and_then(|t| extract_yt_thumb(t, ThumbSize::Small));

    Some(MixCard {
        id: id.to_owned(),
        title,
        subtitle,
        accent_rgb,
        accent_rgb_2,
        thumbnail_url,
    })
}

fn parse_ytm_home_response(json: &serde_json::Value) -> (Vec<Track>, Vec<MixCard>) {
    let mut quick_picks = Vec::new();
    let mut mixes = Vec::new();
    let mut seen_tracks = HashSet::new();
    let mut seen_mixes = HashSet::new();
    collect_home_renderers(
        json,
        &mut quick_picks,
        &mut mixes,
        &mut seen_tracks,
        &mut seen_mixes,
    );
    (quick_picks, mixes)
}

async fn handle_load_home(http: &reqwest::Client, rp: &RustyPipe, evt_tx: &Sender<ApiEvent>) {
    let query = rp.query();
    let mut quick_picks: Vec<Track> = Vec::new();
    let mut mixes: Vec<MixCard> = Vec::new();
    let mut seen_tracks: HashSet<String> = HashSet::new();
    let mut seen_mixes: HashSet<String> = HashSet::new();
    let mut personalized = false;

    if let Some(auth) = load_saved_auth_cookie() {
        let body = serde_json::json!({
            "browseId": "FEmusic_home",
            "context": web_remix_context(),
        });
        if let Ok(val) = post_ytm_authenticated(http, &auth, "browse", &body).await {
            let (home_tracks, home_mixes) = parse_ytm_home_response(&val);
            for t in home_tracks {
                if seen_tracks.insert(t.id.clone()) {
                    quick_picks.push(t);
                }
            }
            for m in home_mixes {
                if seen_mixes.insert(m.id.clone()) {
                    mixes.push(m);
                }
            }
            if !quick_picks.is_empty() || !mixes.is_empty() {
                personalized = true;
            }
        }

        if quick_picks.len() < 8 {
            if let Ok(hist) = query.music_history().await {
                for h in &hist.items {
                    if seen_tracks.insert(h.item.id.clone()) {
                        quick_picks.push(map_track_item(&h.item));
                        personalized = true;
                    }
                    if quick_picks.len() >= 16 {
                        break;
                    }
                }
            }
            if quick_picks.len() < 8
                && let Ok(liked) = query.music_liked_tracks().await
            {
                for item in &liked.tracks.items {
                    if seen_tracks.insert(item.id.clone()) {
                        quick_picks.push(map_track_item(item));
                        personalized = true;
                    }
                    if quick_picks.len() >= 16 {
                        break;
                    }
                }
            }
        }

        if mixes.len() < 6 {
            if let Ok(pls) = query.music_saved_playlists().await {
                for pl in &pls.items {
                    if seen_mixes.insert(pl.id.clone()) {
                        mixes.push(map_playlist_item_to_mix(pl));
                        personalized = true;
                    }
                    if mixes.len() >= 12 {
                        break;
                    }
                }
            }
            if mixes.len() < 6
                && let Ok(albs) = query.music_saved_albums().await
            {
                for alb in &albs.items {
                    if seen_mixes.insert(alb.id.clone()) {
                        mixes.push(map_album_item_to_mix(alb));
                        personalized = true;
                    }
                    if mixes.len() >= 12 {
                        break;
                    }
                }
            }
        }
    }

    if (quick_picks.is_empty() || mixes.is_empty())
        && let Ok(charts) = query.music_charts(None).await
    {
        if quick_picks.is_empty() {
            for item in charts
                .top_tracks
                .iter()
                .chain(charts.trending_tracks.iter())
            {
                if seen_tracks.insert(item.id.clone()) {
                    quick_picks.push(map_track_item(item));
                }
                if quick_picks.len() >= 16 {
                    break;
                }
            }
        }
        if mixes.is_empty() {
            for pl in &charts.playlists {
                if seen_mixes.insert(pl.id.clone()) {
                    mixes.push(map_playlist_item_to_mix(pl));
                }
                if mixes.len() >= 12 {
                    break;
                }
            }
        }
    }

    if mixes.len() < 6
        && let Ok(albums) = query.music_new_albums().await
    {
        for album in &albums {
            if seen_mixes.insert(album.id.clone()) {
                mixes.push(map_album_item_to_mix(album));
            }
            if mixes.len() >= 12 {
                break;
            }
        }
    }

    if quick_picks.is_empty() {
        match query.music_search_tracks("top hits").await {
            Ok(res) => {
                for item in &res.items.items {
                    if seen_tracks.insert(item.id.clone()) {
                        quick_picks.push(map_track_item(item));
                    }
                    if quick_picks.len() >= 16 {
                        break;
                    }
                }
            }
            Err(e) => {
                let _ = evt_tx.send(ApiEvent::Error(format!(
                    "Gagal memuat Beranda YouTube Music: {e}"
                )));
                return;
            }
        }
    }

    let _ = evt_tx.send(ApiEvent::HomeLoaded {
        quick_picks,
        mixes,
        personalized,
    });
}

async fn handle_load_explore(rp: &RustyPipe, evt_tx: &Sender<ApiEvent>) {
    let query = rp.query();
    let mut new_releases: Vec<MixCard> = Vec::new();
    let mut trending_tracks: Vec<Track> = Vec::new();
    let mut genres: Vec<GenreChip> = Vec::new();
    let mut seen_mixes = HashSet::new();
    let mut seen_tracks = HashSet::new();

    if let Ok(albums) = query.music_new_albums().await {
        for album in &albums {
            if seen_mixes.insert(album.id.clone()) {
                new_releases.push(map_album_item_to_mix(album));
            }
            if new_releases.len() >= 12 {
                break;
            }
        }
    }

    if let Ok(videos) = query.music_new_videos().await {
        for item in &videos {
            if seen_tracks.insert(item.id.clone()) {
                trending_tracks.push(map_track_item(item));
            }
            if trending_tracks.len() >= 10 {
                break;
            }
        }
    }

    if let Ok(charts) = query.music_charts(None).await {
        for item in charts
            .trending_tracks
            .iter()
            .chain(charts.top_tracks.iter())
        {
            if seen_tracks.insert(item.id.clone()) {
                trending_tracks.push(map_track_item(item));
            }
            if trending_tracks.len() >= 20 {
                break;
            }
        }
    }

    if let Ok(genre_items) = query.music_genres().await {
        for g in genre_items.into_iter().take(24) {
            let r = ((g.color >> 16) & 0xFF) as u8;
            let gr = ((g.color >> 8) & 0xFF) as u8;
            let b = (g.color & 0xFF) as u8;
            let accent_rgb = if r == 0 && gr == 0 && b == 0 {
                deterministic_accent(&g.id).0
            } else {
                [r, gr, b]
            };
            genres.push(GenreChip {
                id: g.id,
                name: g.name,
                accent_rgb,
            });
        }
    }

    let _ = evt_tx.send(ApiEvent::ExploreLoaded {
        new_releases,
        trending_tracks,
        genres,
    });
}

async fn handle_load_genre(rp: &RustyPipe, id: &str, name: &str, evt_tx: &Sender<ApiEvent>) {
    let query = rp.query();
    let mut resolved_name = name.to_owned();
    let mut sections: Vec<GenreSection> = Vec::new();

    if let Ok(genre) = query.music_genre(id).await {
        if !genre.name.trim().is_empty() {
            resolved_name = genre.name;
        }
        for section in &genre.sections {
            if section.playlists.is_empty() {
                continue;
            }
            let title = if section.name.trim().is_empty() {
                "Playlist pilihan".to_owned()
            } else {
                section.name.clone()
            };
            let playlists = section
                .playlists
                .iter()
                .map(map_playlist_item_to_mix)
                .collect();
            sections.push(GenreSection {
                title,
                subgenre_id: section.subgenre_id.clone(),
                playlists,
            });
        }
    }

    // Fallback to curated playlists search (never literal song-title search).
    if sections.is_empty()
        && let Ok(res) = query.music_search_playlists(name, false).await
    {
        let playlists: Vec<MixCard> = res
            .items
            .items
            .iter()
            .take(16)
            .map(map_playlist_item_to_mix)
            .collect();
        if !playlists.is_empty() {
            sections.push(GenreSection {
                title: format!("Playlist {resolved_name}"),
                subgenre_id: None,
                playlists,
            });
        }
    }

    let _ = evt_tx.send(ApiEvent::GenreLoaded {
        name: resolved_name,
        sections,
    });
}

async fn handle_search(
    rp: &RustyPipe,
    query_str: &str,
    filter: SearchFilter,
    evt_tx: &Sender<ApiEvent>,
) {
    let trimmed = query_str.trim();
    if trimmed.is_empty() {
        return;
    }

    let query = rp.query();
    let mut tracks: Vec<Track> = Vec::new();
    let mut playlists: Vec<MixCard> = Vec::new();

    match filter {
        SearchFilter::Songs => match query.music_search_tracks(trimmed).await {
            Ok(res) => {
                tracks = res.items.items.iter().map(map_track_item).collect();
            }
            Err(e) => {
                let _ = evt_tx.send(ApiEvent::Error(format!("Pencarian lagu gagal: {e}")));
                return;
            }
        },
        SearchFilter::Playlists => match query.music_search_playlists(trimmed, false).await {
            Ok(res) => {
                playlists = res
                    .items
                    .items
                    .iter()
                    .map(map_playlist_item_to_mix)
                    .collect();
            }
            Err(e) => {
                let _ = evt_tx.send(ApiEvent::Error(format!(
                    "Pencarian playlist gagal: {e}"
                )));
                return;
            }
        },
        SearchFilter::Albums => match query.music_search_albums(trimmed).await {
            Ok(res) => {
                playlists = res.items.items.iter().map(map_album_item_to_mix).collect();
            }
            Err(e) => {
                let _ = evt_tx.send(ApiEvent::Error(format!("Pencarian album gagal: {e}")));
                return;
            }
        },
        SearchFilter::All | SearchFilter::Artists => match query.music_search_main(trimmed).await {
            Ok(res) => {
                for item in &res.items.items {
                    match item {
                        MusicItem::Track(t) => tracks.push(map_track_item(t)),
                        MusicItem::Playlist(p) => playlists.push(map_playlist_item_to_mix(p)),
                        MusicItem::Album(a) => playlists.push(map_album_item_to_mix(a)),
                        MusicItem::Artist(_) | MusicItem::User(_) => {}
                    }
                }
                if tracks.is_empty()
                    && let Ok(tr) = query.music_search_tracks(trimmed).await
                {
                    tracks = tr.items.items.iter().map(map_track_item).collect();
                }
            }
            Err(e) => {
                let _ = evt_tx.send(ApiEvent::Error(format!("Pencarian gagal: {e}")));
                return;
            }
        },
    }

    let _ = evt_tx.send(ApiEvent::SearchLoaded {
        query: trimmed.to_owned(),
        tracks,
        playlists,
    });
}

async fn handle_load_playlist(rp: &RustyPipe, id: &str, evt_tx: &Sender<ApiEvent>) {
    let query = rp.query();

    // Album browse IDs start with `MPREb_`.
    if id.starts_with("MPREb_") {
        match query.music_album(id).await {
            Ok(album) => {
                let tracks: Vec<Track> = album.tracks.iter().map(map_track_item).collect();
                let total_sec: u32 = tracks.iter().map(|t| t.duration_sec).sum();
                let artist_text = join_artists(&album.artists);
                let subtitle = if artist_text.is_empty() {
                    format!("Album • {} lagu", tracks.len())
                } else {
                    format!("{artist_text} • {} lagu", tracks.len())
                };
                let summary = PlaylistSummary {
                    id: album.id.clone(),
                    title: album.name.clone(),
                    subtitle,
                    track_count: tracks.len(),
                    duration_label: format_total_duration(total_sec),
                };
                let _ = evt_tx.send(ApiEvent::PlaylistLoaded(PlaylistDetail {
                    summary,
                    tracks,
                    thumbnail_url: pick_thumbnail_url(&album.cover, ThumbSize::Large),
                }));
            }
            Err(e) => {
                let _ = evt_tx.send(ApiEvent::Error(format!("Gagal memuat album: {e}")));
            }
        }
        return;
    }

    let res = if id == "LM" {
        query.music_liked_tracks().await
    } else {
        query.music_playlist(id).await
    };

    match res {
        Ok(pl) => {
            let tracks: Vec<Track> = pl.tracks.items.iter().map(map_track_item).collect();
            let total_sec: u32 = tracks.iter().map(|t| t.duration_sec).sum();
            let count = pl
                .track_count
                .map(|c| c as usize)
                .unwrap_or(tracks.len());
            let owner = pl
                .channel
                .as_ref()
                .map(|c| c.name.as_str())
                .unwrap_or("YouTube Music");
            let summary = PlaylistSummary {
                id: pl.id.clone(),
                title: pl.name.clone(),
                subtitle: format!("{owner} • {count} lagu"),
                track_count: count,
                duration_label: format_total_duration(total_sec),
            };
            let _ = evt_tx.send(ApiEvent::PlaylistLoaded(PlaylistDetail {
                summary,
                tracks,
                thumbnail_url: pick_thumbnail_url(&pl.thumbnail, ThumbSize::Large),
            }));
        }
        Err(e) => {
            // Personalized mixes/radios from FEmusic_home use `RD...` IDs.
            if id.starts_with("RD") {
                let radio_res = match query.clone().authenticated().music_radio(id).await {
                    Ok(r) => Ok(r),
                    Err(_) => query.music_radio(id).await,
                };
                if let Ok(radio) = radio_res {
                    let tracks: Vec<Track> = radio.items.iter().map(map_track_item).collect();
                    let total_sec: u32 = tracks.iter().map(|t| t.duration_sec).sum();
                    let count = tracks.len();
                    let summary = PlaylistSummary {
                        id: id.to_owned(),
                        title: String::new(),
                        subtitle: format!("Auto Mix • {count} lagu"),
                        track_count: count,
                        duration_label: format_total_duration(total_sec),
                    };
                    let _ = evt_tx.send(ApiEvent::PlaylistLoaded(PlaylistDetail {
                        summary,
                        tracks,
                        thumbnail_url: None,
                    }));
                    return;
                }
            }
            let _ = evt_tx.send(ApiEvent::Error(format!("Gagal memuat playlist: {e}")));
        }
    }
}

async fn fetch_radio_tracks(rp: &RustyPipe, video_id: &str) -> Vec<Track> {
    let query = rp.query();
    let radio_res = match query.clone().authenticated().music_radio_track(video_id).await {
        Ok(r) => Ok(r),
        Err(_) => query.music_radio_track(video_id).await,
    };
    match radio_res {
        Ok(radio) => radio
            .items
            .iter()
            .filter(|t| t.id != video_id)
            .take(25)
            .map(map_track_item)
            .collect(),
        Err(_) => Vec::new(),
    }
}

async fn handle_load_auto_mix(
    rp: &RustyPipe,
    video_id: &str,
    auto_play_first: bool,
    evt_tx: &Sender<ApiEvent>,
) {
    let tracks = fetch_radio_tracks(rp, video_id).await;
    let _ = evt_tx.send(ApiEvent::AutoMixLoaded {
        seed_video_id: video_id.to_owned(),
        tracks,
        auto_play_first,
    });
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0F;
            out.push(char::from(if hi < 10 { b'0' + hi } else { b'A' + hi - 10 }));
            out.push(char::from(if lo < 10 { b'0' + lo } else { b'A' + lo - 10 }));
        }
    }
    out
}

fn strip_bracketed_tags(input: &str, open: char, close: char, only_noise: bool) -> String {
    let noise_words = [
        "official",
        "video",
        "audio",
        "lyric",
        "lyrics",
        "visualizer",
        "mv",
        "m/v",
        "hd",
        "4k",
        "live",
        "ver.",
        "version",
        "feat",
        "ft.",
    ];
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len_utf8()..];
        if let Some(end) = after_open.find(close) {
            let inner = &after_open[..end];
            let inner_lower = inner.to_ascii_lowercase();
            let should_drop =
                !only_noise || noise_words.iter().any(|w| inner_lower.contains(w));
            if !should_drop {
                out.push(open);
                out.push_str(inner);
                out.push(close);
            }
            rest = &after_open[end + close.len_utf8()..];
        } else {
            out.push(open);
            rest = after_open;
        }
    }
    out.push_str(rest);
    out
}

fn clean_lyrics_query(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let s = strip_bracketed_tags(trimmed, '【', '】', false);
    let s = strip_bracketed_tags(&s, '(', ')', true);
    let s = strip_bracketed_tags(&s, '[', ']', true);
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        trimmed.to_owned()
    } else {
        collapsed
    }
}

fn parse_lrc_timestamp(tag: &str) -> Option<f32> {
    let (min_str, rest) = tag.split_once(':')?;
    if min_str.is_empty() || !min_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mins: f32 = min_str.parse().ok()?;
    let (sec_str, frac_sec) = if let Some((s, frac)) = rest.split_once('.') {
        if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let denom = 10f32.powi(frac.len().min(6) as i32);
        let frac_val: f32 = frac[..frac.len().min(6)].parse().ok()?;
        (s, frac_val / denom)
    } else {
        (rest, 0.0)
    };
    if sec_str.is_empty() || !sec_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secs: f32 = sec_str.parse().ok()?;
    Some(mins * 60.0 + secs + frac_sec)
}

fn parse_lrc_lyrics(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim_start();
        let mut timestamps = Vec::new();
        let mut invalid_header = false;
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let inside = &after_open[..close_idx];
            if let Some(ts) = parse_lrc_timestamp(inside) {
                timestamps.push(ts);
                rest = &after_open[close_idx + 1..];
            } else {
                if timestamps.is_empty() {
                    invalid_header = true;
                }
                break;
            }
        }
        if invalid_header || timestamps.is_empty() {
            continue;
        }
        let text = rest.trim();
        if text.is_empty() {
            continue;
        }
        for ts in timestamps {
            out.push(LyricLine {
                time_sec: Some(ts),
                text: text.to_owned(),
            });
        }
    }
    out.sort_by(|a, b| {
        a.time_sec
            .unwrap_or(0.0)
            .total_cmp(&b.time_sec.unwrap_or(0.0))
    });
    out
}

const LRCLIB_USER_AGENT: &str = "YTM-rust/0.1 (https://github.com/Anandiaz/ytm-lite)";

fn extract_lrclib_entry(entry: &serde_json::Value) -> (Option<Vec<LyricLine>>, Option<Vec<LyricLine>>) {
    let synced = entry
        .get("syncedLyrics")
        .and_then(|v| v.as_str())
        .map(parse_lrc_lyrics)
        .filter(|v| !v.is_empty());
    let plain = entry
        .get("plainLyrics")
        .and_then(|v| v.as_str())
        .map(|s| {
            parse_lyrics_lines(s)
                .into_iter()
                .map(|text| LyricLine {
                    time_sec: None,
                    text,
                })
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    (synced, plain)
}

async fn fetch_lrclib_lyrics(
    http: &reqwest::Client,
    title: &str,
    artist: &str,
    duration_sec: u32,
) -> Option<(Vec<LyricLine>, bool)> {
    let clean_title = clean_lyrics_query(title);
    let clean_artist = clean_lyrics_query(artist);
    if clean_title.is_empty() {
        return None;
    }

    let mut plain_fallback: Option<Vec<LyricLine>> = None;

    // 1. Exact lookup via `/api/get`
    if !clean_artist.is_empty() {
        let mut url = format!(
            "https://lrclib.net/api/get?track_name={}&artist_name={}",
            percent_encode_query(&clean_title),
            percent_encode_query(&clean_artist)
        );
        if duration_sec > 0 {
            url.push_str(&format!("&duration={duration_sec}"));
        }
        if let Ok(resp) = http
            .get(&url)
            .header(reqwest::header::USER_AGENT, LRCLIB_USER_AGENT)
            .send()
            .await
            && resp.status().is_success()
            && let Ok(raw) = resp.bytes().await
            && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw)
        {
            let (synced, plain) = extract_lrclib_entry(&json);
            if let Some(lines) = synced {
                return Some((lines, true));
            }
            if plain.is_some() {
                plain_fallback = plain;
            }
        }
    }

    // 2. Fuzzy search via `/api/search`
    let q = if clean_artist.is_empty() {
        clean_title.clone()
    } else {
        format!("{clean_title} {clean_artist}")
    };
    let search_url = format!(
        "https://lrclib.net/api/search?q={}",
        percent_encode_query(&q)
    );
    if let Ok(resp) = http
        .get(&search_url)
        .header(reqwest::header::USER_AGENT, LRCLIB_USER_AGENT)
        .send()
        .await
        && resp.status().is_success()
        && let Ok(raw) = resp.bytes().await
        && let Ok(serde_json::Value::Array(items)) = serde_json::from_slice(&raw)
    {
        let mut first_synced: Option<Vec<LyricLine>> = None;
        for item in &items {
            let (synced, plain) = extract_lrclib_entry(item);
            if let Some(lines) = synced {
                let dur_ok = if duration_sec > 0 {
                    item.get("duration")
                        .and_then(|v| v.as_f64())
                        .is_some_and(|d| (d - f64::from(duration_sec)).abs() <= 12.0)
                } else {
                    true
                };
                if dur_ok {
                    return Some((lines, true));
                }
                if first_synced.is_none() {
                    first_synced = Some(lines);
                }
            } else if plain_fallback.is_none() && plain.is_some() {
                plain_fallback = plain;
            }
        }
        if let Some(lines) = first_synced {
            return Some((lines, true));
        }
    }

    plain_fallback.map(|lines| (lines, false))
}

async fn handle_load_track_extras(
    http: &reqwest::Client,
    rp: &RustyPipe,
    video_id: &str,
    title: &str,
    artist: &str,
    duration_sec: u32,
    evt_tx: &Sender<ApiEvent>,
) {
    let query = rp.query();

    let (mut lyrics, mut lyrics_synced) =
        fetch_lrclib_lyrics(http, title, artist, duration_sec)
            .await
            .unwrap_or_else(|| (Vec::new(), false));

    if lyrics.is_empty()
        && let Ok(details) = query.music_details(video_id).await
        && let Some(lyrics_id) = details.lyrics_id
        && let Ok(lyr) = query.music_lyrics(&lyrics_id).await
    {
        lyrics = parse_lyrics_lines(&lyr.body)
            .into_iter()
            .map(|text| LyricLine {
                time_sec: None,
                text,
            })
            .collect();
        lyrics_synced = false;
    }

    let up_next = fetch_radio_tracks(rp, video_id).await;

    let _ = evt_tx.send(ApiEvent::TrackExtrasLoaded {
        video_id: video_id.to_owned(),
        lyrics,
        lyrics_synced,
        up_next,
    });
}

/// Extract YouTube `visitorData` token (JSON string starting with `"Cg"`) from `/sw.js_data`.
fn extract_visitor_data_from_sw_js(body: &str) -> Option<String> {
    let mut search = body;
    while let Some(idx) = search.find("\"Cg") {
        let rest = &search[idx + 1..];
        if let Some(end) = rest.find('"') {
            let candidate = &rest[..end];
            if candidate.len() >= 12
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'%' | b'_' | b'-'))
            {
                return Some(candidate.to_owned());
            }
            search = &rest[end + 1..];
        } else {
            break;
        }
    }
    None
}

pub(crate) async fn fetch_visitor_data(http: &reqwest::Client) -> Option<String> {
    let resp = http
        .get(SW_JS_DATA_URL)
        .header(reqwest::header::USER_AGENT, VISIONOS_USER_AGENT)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    extract_visitor_data_from_sw_js(&body)
}

fn json_u64(val: &serde_json::Value) -> Option<u64> {
    val.as_u64()
        .or_else(|| val.as_str().and_then(|s| s.parse::<u64>().ok()))
}

fn pick_closest_visionos<'a>(
    list: &[&'a VisionAudioFormat],
    target: i64,
) -> Option<&'a VisionAudioFormat> {
    list.iter()
        .copied()
        .min_by_key(|f| (i64::from(f.bitrate_bps) - target).abs())
}

fn select_best_visionos_format(
    formats: &[VisionAudioFormat],
    quality: AudioQuality,
) -> Option<&VisionAudioFormat> {
    if formats.is_empty() {
        return None;
    }

    let opus: Vec<&VisionAudioFormat> = formats.iter().filter(|f| f.is_opus).collect();
    let aac_lc: Vec<&VisionAudioFormat> = formats
        .iter()
        .filter(|f| f.is_m4a && !f.is_he_aac)
        .collect();

    match quality {
        // Prefer 48 kHz WebM/Opus (itag 249 ~50k) over SBR-less 22 kHz HE-AAC (itag 139).
        AudioQuality::Low => {
            if !opus.is_empty() {
                pick_closest_visionos(&opus, 50_000)
            } else if !aac_lc.is_empty() {
                pick_closest_visionos(&aac_lc, 50_000)
            } else {
                let all: Vec<&VisionAudioFormat> = formats.iter().collect();
                pick_closest_visionos(&all, 50_000)
            }
        }
        // Prefer 48 kHz WebM/Opus (itag 251 ~131k), matching YouTube Music WebView2.
        AudioQuality::Normal => {
            if !opus.is_empty() {
                pick_closest_visionos(&opus, 131_000)
            } else if !aac_lc.is_empty() {
                pick_closest_visionos(&aac_lc, 131_000)
            } else {
                let all: Vec<&VisionAudioFormat> = formats.iter().collect();
                pick_closest_visionos(&all, 131_000)
            }
        }
        // Prefer >=200 kbps AAC-LC (e.g. Premium itag 141) if available, else highest Opus 48 kHz.
        AudioQuality::High => {
            if let Some(hq_aac) = aac_lc
                .iter()
                .copied()
                .filter(|f| f.bitrate_bps >= 200_000)
                .max_by_key(|f| f.bitrate_bps)
            {
                Some(hq_aac)
            } else if !opus.is_empty() {
                opus.into_iter().max_by_key(|f| f.bitrate_bps)
            } else if !aac_lc.is_empty() {
                aac_lc.into_iter().max_by_key(|f| f.bitrate_bps)
            } else {
                formats.iter().max_by_key(|f| f.bitrate_bps)
            }
        }
    }
}

fn parse_visionos_player_response(
    video_id: &str,
    json: &serde_json::Value,
    quality: AudioQuality,
) -> Result<ResolvedStream, String> {
    let status = json["playabilityStatus"]["status"].as_str().unwrap_or("");
    if status != "OK" {
        let reason = json["playabilityStatus"]["reason"]
            .as_str()
            .unwrap_or("unknown reason");
        return Err(format!("VISIONOS playability status={status}: {reason}"));
    }

    let duration_sec = json_u64(&json["videoDetails"]["lengthSeconds"])
        .map(|d| d.min(u64::from(u32::MAX)) as u32)
        .unwrap_or(0);

    let Some(adaptive) = json["streamingData"]["adaptiveFormats"].as_array() else {
        return Err("VISIONOS response missing adaptiveFormats".into());
    };

    let mut formats = Vec::new();
    for item in adaptive {
        let Some(mime) = item["mimeType"].as_str() else {
            continue;
        };
        let mime_lower = mime.to_ascii_lowercase();
        if !mime_lower.starts_with("audio/") {
            continue;
        }
        let Some(url) = item["url"].as_str().filter(|u| !u.is_empty()) else {
            continue;
        };
        if item
            .get("drmFamilies")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty())
        {
            continue;
        }
        let itag = json_u64(&item["itag"]).unwrap_or(0) as u32;
        let avg_br = json_u64(&item["averageBitrate"]).unwrap_or(0) as u32;
        let br = json_u64(&item["bitrate"]).unwrap_or(0) as u32;
        let bitrate_bps = if avg_br > 0 { avg_br } else { br };
        let size_bytes = json_u64(&item["contentLength"]).unwrap_or(0);
        let is_m4a = mime_lower.starts_with("audio/mp4");
        let is_opus = mime_lower.contains("opus") || mime_lower.starts_with("audio/webm");
        let is_he_aac = mime_lower.contains("mp4a.40.5") || mime_lower.contains("mp4a.40.29");

        formats.push(VisionAudioFormat {
            itag,
            url: url.to_owned(),
            mime: mime.to_owned(),
            bitrate_bps,
            size_bytes,
            is_m4a,
            is_opus,
            is_he_aac,
        });
    }

    let best = select_best_visionos_format(&formats, quality)
        .ok_or_else(|| "VISIONOS response has no playable audio formats".to_string())?;

    let loudness_db = json["playerConfig"]["audioConfig"]["loudnessDb"]
        .as_f64()
        .or_else(|| json["playerConfig"]["audioConfig"]["perceptualLoudnessDb"].as_f64())
        .map(|v| v as f32)
        .filter(|v| v.is_finite());

    Ok(ResolvedStream {
        video_id: video_id.to_owned(),
        url: best.url.clone(),
        bitrate_bps: best.bitrate_bps,
        mime: best.mime.clone(),
        is_m4a: best.is_m4a,
        duration_sec,
        size_bytes: best.size_bytes,
        loudness_db,
    })
}

pub(crate) async fn resolve_stream_visionos(
    http: &reqwest::Client,
    visitor_data: &mut Option<String>,
    video_id: &str,
    quality: AudioQuality,
) -> Result<ResolvedStream, String> {
    if visitor_data.is_none() {
        *visitor_data = fetch_visitor_data(http).await;
    }

    let mut client_obj = serde_json::json!({
        "clientName": VISIONOS_CLIENT_NAME,
        "clientVersion": VISIONOS_CLIENT_VERSION,
        "deviceMake": "Apple",
        "deviceModel": "RealityDevice17,1",
        "osName": "visionOS",
        "osVersion": "26.5.23O471",
        "userAgent": VISIONOS_USER_AGENT,
        "hl": "en",
        "gl": "US",
    });
    if let Some(ref vd) = *visitor_data {
        client_obj["visitorData"] = serde_json::Value::String(vd.clone());
    }
    let body = serde_json::json!({
        "videoId": video_id,
        "context": { "client": client_obj },
        "contentCheckOk": true,
        "racyCheckOk": true,
    });

    let mut req = http
        .post(VISIONOS_PLAYER_URL)
        .header(reqwest::header::USER_AGENT, VISIONOS_USER_AGENT)
        .header("X-YouTube-Client-Name", VISIONOS_CLIENT_ID)
        .header("X-YouTube-Client-Version", VISIONOS_CLIENT_VERSION)
        .header(reqwest::header::ORIGIN, "https://www.youtube.com")
        .header(reqwest::header::CONTENT_TYPE, "application/json");
    if let Some(ref vd) = *visitor_data {
        req = req.header("X-Goog-Visitor-Id", vd);
    }

    let payload = serde_json::to_vec(&body)
        .map_err(|e| format!("VISIONOS JSON serialize failed: {e}"))?;

    let resp = req
        .body(payload)
        .send()
        .await
        .map_err(|e| format!("VISIONOS player request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("VISIONOS player HTTP {}", resp.status()));
    }

    let raw = resp
        .bytes()
        .await
        .map_err(|e| format!("VISIONOS body read failed: {e}"))?;
    let val: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|e| format!("VISIONOS JSON parse failed: {e}"))?;
    parse_visionos_player_response(video_id, &val, quality)
}

async fn handle_resolve_stream_fallback(
    rp: &RustyPipe,
    video_id: &str,
    quality: AudioQuality,
    evt_tx: &Sender<ApiEvent>,
) {
    match rp.query().player(video_id).await {
        Ok(player) => {
            if let Some(stream) = select_best_audio_stream(&player.audio_streams, quality) {
                let is_m4a = is_m4a_stream(stream);
                let _ = evt_tx.send(ApiEvent::StreamResolved(ResolvedStream {
                    video_id: video_id.to_owned(),
                    url: stream.url.clone(),
                    bitrate_bps: effective_bitrate(stream),
                    mime: stream.mime.clone(),
                    is_m4a,
                    duration_sec: player.details.duration,
                    size_bytes: stream.size,
                    loudness_db: stream.loudness_db.filter(|v| v.is_finite()),
                }));
            } else {
                let _ = evt_tx.send(ApiEvent::Error(format!(
                    "Tidak ada stream audio untuk video {video_id}"
                )));
            }
        }
        Err(e) => {
            let _ = evt_tx.send(ApiEvent::Error(format!(
                "Gagal mengambil stream audio ({video_id}): {e}"
            )));
        }
    }
}

async fn handle_fetch_thumbnail(
    http: &reqwest::Client,
    cache: &mut ThumbCache,
    url: &str,
    size: ThumbSize,
    session_bytes: &Arc<AtomicU64>,
    evt_tx: &Sender<ApiEvent>,
) {
    let key = thumbs::cache_key(url, size);
    if let Some(cached) = cache.get(&key) {
        let _ = evt_tx.send(ApiEvent::ThumbnailLoaded {
            url: url.to_owned(),
            size,
            thumb: cached.clone(),
            evicted_key: None,
        });
        return;
    }

    match thumbs::fetch_thumbnail(http, url, size, Some(session_bytes)).await {
        Ok(thumb) => {
            let evicted_key = cache.insert(key, thumb.clone());
            let total = session_bytes.load(Ordering::Relaxed);
            let _ = evt_tx.send(ApiEvent::SessionBytesUpdated(total));
            let _ = evt_tx.send(ApiEvent::ThumbnailLoaded {
                url: url.to_owned(),
                size,
                thumb,
                evicted_key,
            });
        }
        Err(_) => {
            // Silently ignore thumbnail fetch errors so UI keeps gradient fallback cleanly.
        }
    }
}

async fn handle_load_library(rp: &RustyPipe, evt_tx: &Sender<ApiEvent>) {
    let query = rp.query();
    let mut data = LibraryData::default();

    let playlists_res = query.music_saved_playlists().await;
    let liked_res = query.music_liked_tracks().await;

    if playlists_res.is_err() && liked_res.is_err() {
        // Unauthenticated or expired session — keep app running cleanly without crashing.
        let _ = evt_tx.send(ApiEvent::AuthUpdated {
            status: AuthStatus {
                logged_in: false,
                method: "none".into(),
                account_name: None,
                account_handle: None,
            },
            message: "Belum masuk akun YouTube Music (mode tamu aktif)".into(),
        });
        let _ = evt_tx.send(ApiEvent::LibraryLoaded(data));
        return;
    }

    if let Ok(pl_page) = playlists_res {
        data.playlists = pl_page
            .items
            .iter()
            .map(map_playlist_item_to_summary)
            .collect();
    }

    if let Ok(liked) = liked_res {
        data.liked_tracks = liked.tracks.items.iter().map(map_track_item).collect();
    }

    let _ = evt_tx.send(ApiEvent::LibraryLoaded(data));
}

async fn handle_set_cookie(
    http: &reqwest::Client,
    rp: &RustyPipe,
    raw: &str,
    evt_tx: &Sender<ApiEvent>,
) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        let _ = evt_tx.send(ApiEvent::Error("Cookie kosong".into()));
        return;
    }

    // Detect Netscape cookies.txt format vs raw HTTP `Cookie:` header string.
    let res = if trimmed.contains('\t') && trimmed.contains(".youtube.com") {
        rp.user_auth_set_cookie_txt(trimmed).await
    } else {
        rp.user_auth_set_cookie(trimmed).await
    };

    match res {
        Ok(()) => {
            let (account_name, account_handle) = match load_saved_auth_cookie() {
                Some(auth) => match fetch_account_profile(http, &auth).await {
                    Some((n, h)) => (Some(n), h),
                    None => (None, None),
                },
                None => (None, None),
            };
            let _ = evt_tx.send(ApiEvent::AuthUpdated {
                status: AuthStatus {
                    logged_in: true,
                    method: "cookie".into(),
                    account_name,
                    account_handle,
                },
                message: "Berhasil masuk — menyinkronkan Koleksi & Beranda...".into(),
            });
            handle_load_library(rp, evt_tx).await;
            handle_load_home(http, rp, evt_tx).await;
        }
        Err(e) => {
            let _ = evt_tx.send(ApiEvent::Error(format!(
                "Login cookie gagal (pastikan cookie music.youtube.com valid): {e}"
            )));
        }
    }
}

async fn handle_logout(http: &reqwest::Client, rp: &RustyPipe, evt_tx: &Sender<ApiEvent>) {
    let _ = rp.user_auth_remove_cookie().await;
    let _ = rp.user_auth_logout().await;
    let _ = evt_tx.send(ApiEvent::AuthUpdated {
        status: AuthStatus {
            logged_in: false,
            method: "none".into(),
            account_name: None,
            account_handle: None,
        },
        message: "Berhasil keluar akun".into(),
    });
    handle_load_home(http, rp, evt_tx).await;
}

async fn handle_check_auth(http: &reqwest::Client, rp: &RustyPipe, evt_tx: &Sender<ApiEvent>) {
    if rp.user_auth_check_cookie().await.is_ok() {
        let (account_name, account_handle) = match load_saved_auth_cookie() {
            Some(auth) => match fetch_account_profile(http, &auth).await {
                Some((n, h)) => (Some(n), h),
                None => (None, None),
            },
            None => (None, None),
        };
        let _ = evt_tx.send(ApiEvent::AuthUpdated {
            status: AuthStatus {
                logged_in: true,
                method: "cookie".into(),
                account_name,
                account_handle,
            },
            message: "Sesi cookie aktif".into(),
        });
        handle_load_home(http, rp, evt_tx).await;
    } else if rp.user_auth_check_login().await.is_ok() {
        let _ = evt_tx.send(ApiEvent::AuthUpdated {
            status: AuthStatus {
                logged_in: true,
                method: "oauth".into(),
                account_name: None,
                account_handle: None,
            },
            message: "Sesi OAuth aktif".into(),
        });
    } else {
        let _ = evt_tx.send(ApiEvent::AuthUpdated {
            status: AuthStatus {
                logged_in: false,
                method: "none".into(),
                account_name: None,
                account_handle: None,
            },
            message: "Mode tamu (belum login)".into(),
        });
    }
}

// ---------------------------------------------------------------------------
// Pure mapping & stream-selection helpers (unit-testable offline)
// ---------------------------------------------------------------------------

/// Map a `rustypipe` `TrackItem` into our UI `crate::model::Track`.
pub fn map_track_item(item: &TrackItem) -> Track {
    let artist = join_artists(&item.artists);
    let artist = if artist.is_empty() {
        if item.by_va {
            "Various Artists".to_owned()
        } else {
            "Artis Tidak Diketahui".to_owned()
        }
    } else {
        artist
    };

    let album = item
        .album
        .as_ref()
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "Single".to_owned());

    let plays_label = item
        .view_count
        .map(format_plays_id)
        .unwrap_or_default();

    let (accent_rgb, accent_rgb_2) = deterministic_accent(&item.id);

    Track {
        id: item.id.clone(),
        title: item.name.clone(),
        artist,
        album,
        duration_sec: item.duration.unwrap_or(0),
        plays_label,
        accent_rgb,
        accent_rgb_2,
        thumbnail_url: pick_thumbnail_url(&item.cover, ThumbSize::Small),
    }
}

/// Map a `rustypipe` `MusicPlaylistItem` into a `MixCard` for Home/Search shelves.
pub fn map_playlist_item_to_mix(item: &MusicPlaylistItem) -> MixCard {
    let subtitle = match (&item.channel, item.track_count) {
        (Some(ch), Some(n)) => format!("{} • {n} lagu", ch.name),
        (Some(ch), None) => ch.name.clone(),
        (None, Some(n)) => format!("Playlist • {n} lagu"),
        (None, None) => "Playlist YouTube Music".to_owned(),
    };
    let (accent_rgb, accent_rgb_2) = deterministic_accent(&item.id);
    MixCard {
        id: item.id.clone(),
        title: item.name.clone(),
        subtitle,
        accent_rgb,
        accent_rgb_2,
        thumbnail_url: pick_thumbnail_url(&item.thumbnail, ThumbSize::Small),
    }
}

/// Map a `rustypipe` `AlbumItem` into a `MixCard`.
pub fn map_album_item_to_mix(item: &AlbumItem) -> MixCard {
    let artists = join_artists(&item.artists);
    let subtitle = match (artists.is_empty(), item.year) {
        (false, Some(y)) => format!("{artists} • {y}"),
        (false, None) => artists,
        (true, Some(y)) => format!("Album • {y}"),
        (true, None) => "Album".to_owned(),
    };
    let (accent_rgb, accent_rgb_2) = deterministic_accent(&item.id);
    MixCard {
        id: item.id.clone(),
        title: item.name.clone(),
        subtitle,
        accent_rgb,
        accent_rgb_2,
        thumbnail_url: pick_thumbnail_url(&item.cover, ThumbSize::Small),
    }
}

/// Map a `rustypipe` `MusicPlaylistItem` into a sidebar/library `PlaylistSummary`.
pub fn map_playlist_item_to_summary(item: &MusicPlaylistItem) -> PlaylistSummary {
    let track_count = item.track_count.unwrap_or(0) as usize;
    let owner = item
        .channel
        .as_ref()
        .map(|c| c.name.as_str())
        .unwrap_or("YouTube Music");
    let subtitle = if track_count > 0 {
        format!("{owner} • {track_count} lagu")
    } else {
        owner.to_owned()
    };
    PlaylistSummary {
        id: item.id.clone(),
        title: item.name.clone(),
        subtitle,
        track_count,
        duration_label: String::new(),
    }
}

/// Select the best audio-only stream matching `quality`.
///
/// Prefers non-DRM 48 kHz WebM/Opus streams (matching YouTube Music WebView2) and avoids
/// SBR-less 22 kHz HE-AAC (`mp4a.40.5`), falling back gracefully to AAC-LC M4A (`mp4a.40.2`)
/// or any non-DRM audio stream. For `High`, prefers >=200 kbps AAC-LC (e.g. Premium itag 141)
/// if present, otherwise highest Opus.
fn pick_closest_audio<'a>(list: &[&'a AudioStream], target: i64) -> Option<&'a AudioStream> {
    list.iter()
        .copied()
        .min_by_key(|s| (i64::from(effective_bitrate(s)) - target).abs())
}

pub fn select_best_audio_stream(
    streams: &[AudioStream],
    quality: AudioQuality,
) -> Option<&AudioStream> {
    let playable: Vec<&AudioStream> = streams
        .iter()
        .filter(|s| s.drm_track_type.is_none() && !s.url.is_empty())
        .collect();

    if playable.is_empty() {
        return None;
    }

    let opus: Vec<&AudioStream> = playable
        .iter()
        .copied()
        .filter(|s| is_opus_stream(s))
        .collect();
    let aac_lc: Vec<&AudioStream> = playable
        .iter()
        .copied()
        .filter(|s| is_m4a_stream(s) && !is_he_aac_stream(s))
        .collect();

    match quality {
        AudioQuality::Low => {
            if !opus.is_empty() {
                pick_closest_audio(&opus, 50_000)
            } else if !aac_lc.is_empty() {
                pick_closest_audio(&aac_lc, 50_000)
            } else {
                pick_closest_audio(&playable, 50_000)
            }
        }
        AudioQuality::Normal => {
            if !opus.is_empty() {
                pick_closest_audio(&opus, 131_000)
            } else if !aac_lc.is_empty() {
                pick_closest_audio(&aac_lc, 131_000)
            } else {
                pick_closest_audio(&playable, 131_000)
            }
        }
        AudioQuality::High => {
            if let Some(hq_aac) = aac_lc
                .iter()
                .copied()
                .filter(|s| effective_bitrate(s) >= 200_000)
                .max_by_key(|s| effective_bitrate(s))
            {
                Some(hq_aac)
            } else if !opus.is_empty() {
                opus.into_iter().max_by_key(|s| effective_bitrate(s))
            } else if !aac_lc.is_empty() {
                aac_lc.into_iter().max_by_key(|s| effective_bitrate(s))
            } else {
                playable.into_iter().max_by_key(|s| effective_bitrate(s))
            }
        }
    }
}

/// Split raw lyrics text into non-empty display lines.
pub fn parse_lyrics_lines(body: &str) -> Vec<String> {
    body.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn is_m4a_stream(s: &AudioStream) -> bool {
    s.format == AudioFormat::M4a
        || s.codec == AudioCodec::Mp4a
        || s.mime.to_ascii_lowercase().starts_with("audio/mp4")
}

fn is_opus_stream(s: &AudioStream) -> bool {
    s.codec == AudioCodec::Opus
        || s.format == AudioFormat::Webm
        || s.mime.to_ascii_lowercase().contains("opus")
}

fn is_he_aac_stream(s: &AudioStream) -> bool {
    let m = s.mime.to_ascii_lowercase();
    m.contains("mp4a.40.5") || m.contains("mp4a.40.29")
}

fn effective_bitrate(s: &AudioStream) -> u32 {
    if s.average_bitrate > 0 {
        s.average_bitrate
    } else {
        s.bitrate
    }
}

fn join_artists(artists: &[rustypipe::model::ArtistId]) -> String {
    artists
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn pick_thumbnail_url(thumbs: &[Thumbnail], size: ThumbSize) -> Option<String> {
    if thumbs.is_empty() {
        return None;
    }
    let target = size.max_dim();
    let best = thumbs
        .iter()
        .min_by_key(|t| (i64::from(t.width) - i64::from(target)).abs())
        .unwrap_or(&thumbs[0]);
    Some(thumbs::optimize_thumbnail_url(&best.url, size))
}

fn format_plays_id(views: u64) -> String {
    if views >= 1_000_000_000 {
        format!("{:.1} M diputar", views as f64 / 1_000_000_000.0)
    } else if views >= 1_000_000 {
        format!("{:.1} jt diputar", views as f64 / 1_000_000.0)
    } else if views >= 1_000 {
        format!("{} rb diputar", views / 1_000)
    } else {
        format!("{views} diputar")
    }
}

fn format_total_duration(total_sec: u32) -> String {
    let hours = total_sec / 3600;
    let mins = (total_sec % 3600) / 60;
    if hours > 0 {
        format!("{hours} jam {mins} mnt")
    } else {
        format!("{mins} mnt")
    }
}

fn deterministic_accent(seed: &str) -> ([u8; 3], [u8; 3]) {
    const PALETTE: &[([u8; 3], [u8; 3])] = &[
        ([0xE1, 0x1D, 0x48], [0x4C, 0x1D, 0x95]),
        ([0x0E, 0xA5, 0xE9], [0x1E, 0x3A, 0x8A]),
        ([0xF5, 0x9E, 0x0B], [0x99, 0x1B, 0x1B]),
        ([0x10, 0xB9, 0x81], [0x0F, 0x17, 0x2A]),
        ([0x7C, 0x3A, 0xED], [0x3B, 0x07, 0x64]),
        ([0xDB, 0x27, 0x77], [0x50, 0x07, 0x24]),
    ];
    let hash = seed
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture_track_item() -> TrackItem {
        serde_json::from_value(json!({
            "id": "pgXpM4l_MwI",
            "name": "Show",
            "duration": 189,
            "cover": [
                {
                    "url": "https://lh3.googleusercontent.com/cover1=w544-h544-l90-rj",
                    "width": 544,
                    "height": 544
                }
            ],
            "artists": [
                { "id": "UCln9P4Qm3-EAY4aiEPmRwEA", "name": "Ado" }
            ],
            "artist_id": "UCln9P4Qm3-EAY4aiEPmRwEA",
            "album": { "id": "MPREb_zanmu", "name": "Zanmu" },
            "view_count": 184000000,
            "track_type": "track",
            "track_nr": 1,
            "by_va": false
        }))
        .expect("valid TrackItem fixture")
    }

    fn fixture_audio_stream(
        itag: u32,
        bitrate: u32,
        mime: &str,
        format: &str,
        codec: &str,
    ) -> AudioStream {
        serde_json::from_value(json!({
            "url": format!("https://rr1.googlevideo.com/videoplayback?itag={itag}"),
            "itag": itag,
            "bitrate": bitrate,
            "average_bitrate": bitrate,
            "size": 3_200_000,
            "index_range": null,
            "init_range": null,
            "duration_ms": 189000,
            "mime": mime,
            "format": format,
            "codec": codec,
            "channels": 2,
            "loudness_db": -5.0,
            "track": null,
            "drm_track_type": null,
            "drm_systems": []
        }))
        .expect("valid AudioStream fixture")
    }

    #[test]
    fn maps_track_item_fixture_to_model_track() {
        let item = fixture_track_item();
        let track = map_track_item(&item);

        assert_eq!(track.id, "pgXpM4l_MwI");
        assert_eq!(track.title, "Show");
        assert_eq!(track.artist, "Ado");
        assert_eq!(track.album, "Zanmu");
        assert_eq!(track.duration_sec, 189);
        assert_eq!(track.plays_label, "184.0 jt diputar");
        assert_eq!(
            track.thumbnail_url.as_deref(),
            Some("https://lh3.googleusercontent.com/cover1=w120-h120-l90-rj")
        );
    }

    #[test]
    fn selects_m4a_stream_matching_quality_with_fallback() {
        let streams = vec![
            fixture_audio_stream(139, 48_800, "audio/mp4; codecs=\"mp4a.40.5\"", "m4a", "mp4a"),
            fixture_audio_stream(140, 129_500, "audio/mp4; codecs=\"mp4a.40.2\"", "m4a", "mp4a"),
            fixture_audio_stream(141, 256_000, "audio/mp4; codecs=\"mp4a.40.2\"", "m4a", "mp4a"),
            fixture_audio_stream(249, 50_698, "audio/webm; codecs=\"opus\"", "webm", "opus"),
            fixture_audio_stream(251, 131_151, "audio/webm; codecs=\"opus\"", "webm", "opus"),
        ];

        assert_eq!(
            select_best_audio_stream(&streams, AudioQuality::Low).map(|s| s.itag),
            Some(249)
        );
        assert_eq!(
            select_best_audio_stream(&streams, AudioQuality::Normal).map(|s| s.itag),
            Some(251)
        );
        assert_eq!(
            select_best_audio_stream(&streams, AudioQuality::High).map(|s| s.itag),
            Some(141)
        );

        // Graceful fallback to AAC-LC when only M4A is available.
        let m4a_only = vec![
            fixture_audio_stream(139, 48_800, "audio/mp4; codecs=\"mp4a.40.5\"", "m4a", "mp4a"),
            fixture_audio_stream(140, 129_500, "audio/mp4; codecs=\"mp4a.40.2\"", "m4a", "mp4a"),
        ];
        assert_eq!(
            select_best_audio_stream(&m4a_only, AudioQuality::Normal).map(|s| s.itag),
            Some(140)
        );
        assert_eq!(
            select_best_audio_stream(&m4a_only, AudioQuality::Low).map(|s| s.itag),
            Some(140)
        );
    }

    #[test]
    fn parses_lyrics_lines_cleanly() {
        let raw = "  Line one \n\n  Line two\r\n   \nLine three ";
        assert_eq!(
            parse_lyrics_lines(raw),
            vec!["Line one", "Line two", "Line three"]
        );
    }

    #[test]
    fn extracts_visitor_data_from_sw_js_data() {
        let sample = r#")]}'
[["yt",["Cg1234567890_abc-DEF%3D",123]]]"#;
        assert_eq!(
            extract_visitor_data_from_sw_js(sample).as_deref(),
            Some("Cg1234567890_abc-DEF%3D")
        );
        assert_eq!(extract_visitor_data_from_sw_js(r#"["Cgshort"]"#), None);
        assert_eq!(extract_visitor_data_from_sw_js("no token here"), None);
    }

    #[test]
    fn parses_visionos_player_response_and_selects_quality() {
        let payload = json!({
            "playabilityStatus": { "status": "OK" },
            "videoDetails": { "lengthSeconds": "268" },
            "playerConfig": {
                "audioConfig": {
                    "loudnessDb": 4.25
                }
            },
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 139,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                        "bitrate": 50152,
                        "averageBitrate": 48805,
                        "contentLength": "1635573",
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=139"
                    },
                    {
                        "itag": 140,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 130661,
                        "averageBitrate": 129494,
                        "contentLength": "4338505",
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=140"
                    },
                    {
                        "itag": 141,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 256000,
                        "contentLength": 8500000,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=141"
                    },
                    {
                        "itag": 999,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 320000,
                        "contentLength": "9000000",
                        "drmFamilies": ["WIDEVINE"],
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=999"
                    },
                    {
                        "itag": 998,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 128000,
                        "url": ""
                    },
                    {
                        "itag": 249,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 58080,
                        "averageBitrate": 50698,
                        "contentLength": "1698287",
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=249"
                    },
                    {
                        "itag": 251,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "bitrate": 147037,
                        "averageBitrate": 131151,
                        "contentLength": "4393265",
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=251"
                    }
                ]
            }
        });

        let low = parse_visionos_player_response("LyorMhAGkxE", &payload, AudioQuality::Low)
            .expect("low stream");
        assert!(low.url.contains("itag=249"));
        assert_eq!(low.duration_sec, 268);
        assert_eq!(low.size_bytes, 1_698_287);
        assert!(!low.is_m4a);
        assert_eq!(low.loudness_db, Some(4.25));

        let normal = parse_visionos_player_response("LyorMhAGkxE", &payload, AudioQuality::Normal)
            .expect("normal stream");
        assert!(normal.url.contains("itag=251"));
        assert_eq!(normal.bitrate_bps, 131_151);

        let high = parse_visionos_player_response("LyorMhAGkxE", &payload, AudioQuality::High)
            .expect("high stream");
        assert!(high.url.contains("itag=141"));
        assert_eq!(high.size_bytes, 8_500_000);

        let err = parse_visionos_player_response(
            "LyorMhAGkxE",
            &json!({ "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "bot" } }),
            AudioQuality::Normal,
        );
        assert!(err.is_err());
    }

    #[test]
    fn sha1_and_sapisidhash_match_spec() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let hdr = build_sapisidhash("FOO=bar; SAPISID=my_secret; X=1", YTM_ORIGIN, 1_700_000_000);
        let expected = format!(
            "SAPISIDHASH 1700000000_{}",
            sha1_hex(b"1700000000 my_secret https://music.youtube.com")
        );
        assert_eq!(hdr, Some(expected));
        assert_eq!(build_sapisidhash("FOO=bar", YTM_ORIGIN, 1), None);
    }

    #[test]
    fn parses_account_profile_from_account_menu() {
        let payload = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "header": {
                                "activeAccountHeaderRenderer": {
                                    "accountName": { "simpleText": "Anandiaz" },
                                    "channelHandle": { "simpleText": "@anandiaz" }
                                }
                            }
                        }
                    }
                }
            }]
        });
        assert_eq!(
            parse_account_profile(&payload),
            Some(("Anandiaz".to_string(), Some("@anandiaz".to_string())))
        );
        assert_eq!(parse_account_profile(&json!({})), None);
    }

    #[test]
    fn parses_account_profile_from_ytm_runs_format() {
        let payload = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "header": {
                                "activeAccountHeaderRenderer": {
                                    "accountName": { "runs": [{ "text": "Nama Akun" }] },
                                    "email": { "runs": [{ "text": "user@example.com" }] }
                                }
                            }
                        }
                    }
                }
            }]
        });
        assert_eq!(
            parse_account_profile(&payload),
            Some((
                "Nama Akun".to_string(),
                Some("user@example.com".to_string())
            ))
        );
    }

    #[test]
    fn parse_saved_auth_cookie_uses_only_channel_syncid() {
        let primary = json!({
            "auth_cookie": {
                "cookie": "SAPISID=abc",
                "session_index": 1,
                "user_syncid": "123"
            }
        })
        .to_string();
        let parsed_primary = parse_saved_auth_cookie(&primary).expect("primary cookie");
        assert_eq!(parsed_primary.session_index.as_deref(), Some("1"));
        assert_eq!(parsed_primary.channel_syncid, None);

        let brand = json!({
            "auth_cookie": {
                "cookie": "SAPISID=abc",
                "session_index": "2",
                "channel_syncid": "456",
                "user_syncid": "123"
            }
        })
        .to_string();
        let parsed_brand = parse_saved_auth_cookie(&brand).expect("brand cookie");
        assert_eq!(parsed_brand.session_index.as_deref(), Some("2"));
        assert_eq!(parsed_brand.channel_syncid.as_deref(), Some("456"));
    }

    #[test]
    fn parses_ytm_home_response_tracks_and_mixes() {
        let payload = json!({
            "contents": [{
                "musicResponsiveListItemRenderer": {
                    "playlistItemData": { "videoId": "LyorMhAGkxE" },
                    "flexColumns": [
                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Interviewer" }] } } },
                        { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Ado" }, { "text": " • " }, { "text": "3.7 jt diputar" }] } } }
                    ],
                    "thumbnail": {
                        "musicThumbnailRenderer": {
                            "thumbnail": {
                                "thumbnails": [{ "url": "https://lh3.googleusercontent.com/abc=w120-h120-l90-rj", "width": 120 }]
                            }
                        }
                    }
                }
            }, {
                "musicTwoRowItemRenderer": {
                    "title": { "runs": [{ "text": "Supermix Saya" }] },
                    "subtitle": { "runs": [{ "text": "Ado, Yorushika" }] },
                    "navigationEndpoint": {
                        "watchPlaylistEndpoint": { "playlistId": "RDTMAK5uy_supermix" }
                    }
                }
            }]
        });
        let (tracks, mixes) = parse_ytm_home_response(&payload);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "LyorMhAGkxE");
        assert_eq!(tracks[0].title, "Interviewer");
        assert_eq!(tracks[0].artist, "Ado");
        assert_eq!(mixes.len(), 1);
        assert_eq!(mixes[0].id, "RDTMAK5uy_supermix");
        assert_eq!(mixes[0].title, "Supermix Saya");
    }

    #[test]
    fn cleans_lyrics_query_noise() {
        assert_eq!(
            clean_lyrics_query("Blinding Lights (Official Music Video)"),
            "Blinding Lights"
        );
        assert_eq!(
            clean_lyrics_query("Show [Lyrics] (HD)"),
            "Show"
        );
        assert_eq!(
            clean_lyrics_query("【Ado】 Interviewer (Official Audio)"),
            "Interviewer"
        );
    }

    #[test]
    fn parses_lrc_lyrics_and_sorts_timestamps() {
        let sample = "\
[ar:The Weeknd]
[ti:Blinding Lights]
[00:30.18]Second line
[00:27.390]First line
[00:35.00][01:10.50]Repeated chorus
[00:40.00]
";
        let lines = parse_lrc_lyrics(sample);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "First line");
        assert!((lines[0].time_sec.unwrap() - 27.39).abs() < 0.01);
        assert_eq!(lines[1].text, "Second line");
        assert!((lines[1].time_sec.unwrap() - 30.18).abs() < 0.01);
        assert_eq!(lines[2].text, "Repeated chorus");
        assert!((lines[2].time_sec.unwrap() - 35.0).abs() < 0.01);
        assert_eq!(lines[3].text, "Repeated chorus");
        assert!((lines[3].time_sec.unwrap() - 70.5).abs() < 0.01);
    }
}
