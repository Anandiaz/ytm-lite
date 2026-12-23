//! Dedicated audio playback engine (Fase 3 + Opus 48 kHz & 2-layer prefetch).
//!
//! Runs a dedicated worker thread owning `rodio::MixerDeviceSink` and `rodio::Player`,
//! backed by:
//! 1. `ytm-prefetch` thread fetching 256 KiB HTTP range chunks with a 3 MiB LRU cap
//!    and 2-chunk (512 KiB ≈ 32s of 131k Opus) lookahead + 1 transient retry.
//! 2. `ytm-decode` thread demuxing WebM/Opus (`symphonia` MKV + pure-Rust `rusty-opus`
//!    48 kHz) and M4A/MP3/Vorbis (`symphonia`) into a bounded PCM channel (~1.0s) so
//!    `cpal`'s real-time audio callback never blocks on network I/O or decoding.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use reqwest::header::{CONTENT_TYPE, RANGE};
use reqwest::{Client, Response, StatusCode};
use rodio::source::SeekError;
use rodio::{ChannelCount, DeviceSinkBuilder, MixerDeviceSink, Player, SampleRate, Source};
use rusty_opus::OpusDecoder;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CODEC_TYPE_NULL, CODEC_TYPE_OPUS, Decoder as SymphoniaCodec, DecoderOptions,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Size of each HTTP range chunk (256 KiB ≈ 16s of 131 kbps Opus / ~40s of 50 kbps Opus).
const CHUNK_SIZE: usize = 256 * 1024;
/// Maximum cached chunks in RAM (8 × 256 KiB = 2 MiB hard cap).
const MAX_CACHED_CHUNKS: usize = 8;
/// Number of chunks to prefetch ahead of the reader cursor (3 × 256 KiB = 768 KiB ≈ 48s).
const PREFETCH_AHEAD_CHUNKS: u64 = 3;
/// Bounded decoded PCM queue capacity (~2.0s of 48 kHz stereo audio).
const PCM_CHANNEL_CAPACITY: usize = 96;
/// Maximum Opus frame duration at 48 kHz (120 ms = 5760 samples per channel).
const OPUS_MAX_FRAME_SAMPLES: usize = 5760;
/// Delays before retrying transient HTTP/5xx/truncated chunk fetch errors (4 total attempts).
const RETRY_BACKOFFS: [Duration; 3] = [
    Duration::from_millis(150),
    Duration::from_millis(450),
    Duration::from_millis(1000),
];
/// Delay before retrying a transient error when opening the initial chunk.
const INITIAL_RETRY_BACKOFF: Duration = Duration::from_millis(200);
/// Safety cap for forward-skip seeking on non-range sequential streams (4 MiB).
const MAX_FORWARD_SKIP_BYTES: u64 = 4 * 1024 * 1024;
/// Worker poll interval for updating playback position and detecting track end.
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(80);
/// Browser-like User-Agent for YouTube / googlevideo stream endpoints.
const STREAM_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// Matching User-Agent for streams resolved via the `VISIONOS` Innertube client.
const VISIONOS_STREAM_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
/// Single short retry delay for transient HTTP 403 on googlevideo range requests.
const FORBIDDEN_RETRY_BACKOFF: Duration = Duration::from_millis(250);

fn stream_user_agent_for_url(url: &str) -> &'static str {
    if url.contains("c=VISIONOS") {
        VISIONOS_STREAM_USER_AGENT
    } else {
        STREAM_USER_AGENT
    }
}

fn build_stream_http_client(user_agent: &str) -> Result<Client, reqwest::Error> {
    Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(6))
        .read_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(25))
        .build()
}

/// Snapshot of the current audio engine state polled by the UI thread.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioSnapshot {
    pub track_id: Option<String>,
    pub is_playing: bool,
    pub position_sec: f32,
    pub duration_sec: u32,
    pub track_ended: bool,
    pub error: Option<String>,
    pub interrupted_at_sec: Option<f32>,
}

impl AudioSnapshot {
    /// Returns normalized playback progress in `0.0..=1.0`.
    #[allow(dead_code)]
    pub fn progress(&self) -> f32 {
        if self.duration_sec == 0 || !self.position_sec.is_finite() {
            return 0.0;
        }
        (self.position_sec / self.duration_sec as f32).clamp(0.0, 1.0)
    }
}

/// Clamps volume into `0.0..=1.0`, mapping `NaN` safely to `0.0`.
pub fn clamp_volume(vol: f32) -> f32 {
    if vol.is_nan() {
        0.0
    } else {
        vol.clamp(0.0, 1.0)
    }
}

/// Computes linear gain from YouTube's `loudnessDb` value (`10^(-db/20)`), clamped safely.
pub fn loudness_gain(loudness_db: Option<f32>, enabled: bool) -> f32 {
    if !enabled {
        return 1.0;
    }
    let Some(db) = loudness_db.filter(|v| v.is_finite()) else {
        return 1.0;
    };
    10_f32.powf(-db / 20.0).clamp(0.25, 1.5)
}

/// Generic `Read` (+ `Seek`) wrapper that counts all bytes read into an `Arc<AtomicU64>`.
#[allow(dead_code)]
pub struct CountingReader<R> {
    inner: R,
    counter: Arc<AtomicU64>,
}

#[allow(dead_code)]
impl<R> CountingReader<R> {
    pub fn new(inner: R, counter: Arc<AtomicU64>) -> Self {
        Self { inner, counter }
    }

    pub fn bytes_read(&self) -> u64 {
        self.counter.load(Ordering::Relaxed)
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.counter.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// Bounded LRU chunk cache keeping at most `max_chunks` chunks in RAM.
#[derive(Debug)]
struct ChunkCache {
    entries: VecDeque<(u64, Vec<u8>)>,
    max_chunks: usize,
}

impl ChunkCache {
    fn new(max_chunks: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(max_chunks.max(1)),
            max_chunks: max_chunks.max(1),
        }
    }

    fn contains(&self, idx: u64) -> bool {
        self.entries.iter().any(|(k, _)| *k == idx)
    }

    fn get(&mut self, idx: u64) -> Option<&[u8]> {
        let pos = self.entries.iter().position(|(k, _)| *k == idx)?;
        if pos + 1 < self.entries.len()
            && let Some(entry) = self.entries.remove(pos)
        {
            self.entries.push_back(entry);
        }
        self.entries.back().map(|(_, v)| v.as_slice())
    }

    fn insert(&mut self, idx: u64, data: Vec<u8>) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == idx) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.max_chunks {
            self.entries.pop_front();
        }
        self.entries.push_back((idx, data));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Parses the total byte length from an HTTP `Content-Range` header.
/// Example: `"bytes 0-131071/4194304"` -> `Some(4194304)`.
fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_part) = header.trim().rsplit_once('/')?;
    if total_part == "*" {
        return None;
    }
    total_part.trim().parse::<u64>().ok()
}

/// Extracts the base MIME type from a `Content-Type` header (stripping parameters).
fn extract_mime_base(content_type: &str) -> Option<String> {
    let base = content_type.split(';').next()?.trim();
    if base.is_empty() {
        None
    } else {
        Some(base.to_ascii_lowercase())
    }
}

/// Returns `true` for YouTube `googlevideo.com/videoplayback` stream URLs, which
/// ignore the HTTP `Range` header and require the `&range={start}-{end}` query parameter.
fn is_googlevideo_url(url: &str) -> bool {
    url.contains("googlevideo.com") || url.contains("/videoplayback")
}

/// Parses the total byte length from a YouTube `clen=<bytes>` query parameter.
fn parse_clen_from_url(url: &str) -> Option<u64> {
    let without_frag = url.split('#').next()?;
    let (_, query) = without_frag.split_once('?')?;
    for pair in query.split('&') {
        if let Some(val) = pair.strip_prefix("clen=")
            && let Ok(len) = val.parse::<u64>()
        {
            return Some(len);
        }
    }
    None
}

/// Builds a YouTube byte-range URL by replacing or appending `range={start}-{end}`.
fn build_yt_range_url(url: &str, start: u64, end: u64) -> String {
    let (base_with_query, frag) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };

    let mut out = if let Some((base, query)) = base_with_query.split_once('?') {
        let mut params: Vec<&str> = query
            .split('&')
            .filter(|p| !p.is_empty() && !p.starts_with("range="))
            .collect();
        let range_param = format!("range={start}-{end}");
        params.push(&range_param);
        format!("{base}?{}", params.join("&"))
    } else {
        format!("{base_with_query}?range={start}-{end}")
    };

    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// Shared state between `HttpRangeReader` and its background `ytm-prefetch` thread.
struct PrefetchState {
    cache: ChunkCache,
    urgent_chunk: Option<u64>,
    prefetch_from: u64,
    total_len: Option<u64>,
    fatal_error: Option<String>,
    closed: bool,
}

enum FetchChunkError {
    Transient(String),
    Forbidden(String),
    Permanent(String),
}

fn validate_chunk_len(got: usize, expected: Option<usize>) -> Result<(), String> {
    if let Some(exp) = expected
        && got < exp
    {
        return Err(format!("truncated chunk: got {got}/{exp}"));
    }
    Ok(())
}

async fn run_cancellable<T, F>(cancel: &AtomicBool, fut: F) -> Result<T, ()>
where
    F: std::future::Future<Output = T>,
{
    if cancel.load(Ordering::Relaxed) {
        return Err(());
    }
    let mut interval = tokio::time::interval(Duration::from_millis(50));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await;
    tokio::pin!(fut);
    loop {
        tokio::select! {
            res = &mut fut => return Ok(res),
            _ = interval.tick() => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(());
                }
            }
        }
    }
}

fn sleep_cancellable(duration: Duration, cancel: &AtomicBool) -> bool {
    let mut remaining = duration;
    let step = Duration::from_millis(50);
    while !remaining.is_zero() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let nap = remaining.min(step);
        thread::sleep(nap);
        remaining = remaining.saturating_sub(nap);
    }
    !cancel.load(Ordering::Relaxed)
}

#[allow(clippy::too_many_arguments)]
fn fetch_single_chunk_http(
    rt: &tokio::runtime::Runtime,
    client: &Client,
    url: &str,
    use_yt_range: bool,
    start: u64,
    end: u64,
    expected_len: Option<usize>,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, Option<u64>), FetchChunkError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FetchChunkError::Permanent("playback cancelled".into()));
    }

    let send_res = if use_yt_range {
        let range_url = build_yt_range_url(url, start, end);
        rt.block_on(run_cancellable(cancel, async {
            client.get(&range_url).send().await
        }))
    } else {
        let range_header = format!("bytes={start}-{end}");
        rt.block_on(run_cancellable(cancel, async {
            client.get(url).header(RANGE, range_header).send().await
        }))
    };

    let resp = send_res
        .map_err(|()| FetchChunkError::Permanent("playback cancelled".into()))?
        .map_err(|e| FetchChunkError::Transient(format!("HTTP range fetch failed: {e}")))?;

    let status = resp.status();
    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        return Ok((Vec::new(), None));
    }
    if use_yt_range && status == StatusCode::FORBIDDEN {
        return Err(FetchChunkError::Forbidden(format!(
            "HTTP range fetch returned {status}"
        )));
    }
    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        return Err(FetchChunkError::Transient(format!(
            "HTTP range fetch returned {status}"
        )));
    }
    if !status.is_success() {
        return Err(FetchChunkError::Permanent(format!(
            "HTTP range fetch returned {status}"
        )));
    }

    let total_from_header = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total);

    let effective_expected = expected_len.or_else(|| {
        if status == StatusCode::PARTIAL_CONTENT {
            total_from_header
                .map(|t| t.saturating_sub(start).min(end.saturating_sub(start).saturating_add(1)) as usize)
        } else {
            None
        }
    });

    let bytes = rt
        .block_on(run_cancellable(cancel, async { resp.bytes().await }))
        .map_err(|()| FetchChunkError::Permanent("playback cancelled".into()))?
        .map_err(|e| FetchChunkError::Transient(format!("HTTP range body read failed: {e}")))?
        .to_vec();

    if let Err(msg) = validate_chunk_len(bytes.len(), effective_expected) {
        return Err(FetchChunkError::Transient(msg));
    }

    Ok((bytes, total_from_header))
}

#[allow(clippy::too_many_arguments)]
fn fetch_chunk_with_retry(
    rt: &tokio::runtime::Runtime,
    client: &Client,
    url: &str,
    use_yt_range: bool,
    start: u64,
    end: u64,
    expected_len: Option<usize>,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, Option<u64>), String> {
    let mut first_err: Option<String> = None;
    for attempt in 0..=RETRY_BACKOFFS.len() {
        if attempt > 0 && !sleep_cancellable(RETRY_BACKOFFS[attempt - 1], cancel) {
            return Err("playback cancelled".into());
        }
        match fetch_single_chunk_http(
            rt,
            client,
            url,
            use_yt_range,
            start,
            end,
            expected_len,
            cancel,
        ) {
            Ok(res) => return Ok(res),
            Err(FetchChunkError::Permanent(msg)) => return Err(msg),
            Err(FetchChunkError::Forbidden(_)) => {
                if !sleep_cancellable(FORBIDDEN_RETRY_BACKOFF, cancel) {
                    return Err("playback cancelled".into());
                }
                match fetch_single_chunk_http(
                    rt,
                    client,
                    url,
                    use_yt_range,
                    start,
                    end,
                    expected_len,
                    cancel,
                ) {
                    Ok(res) => return Ok(res),
                    Err(
                        FetchChunkError::Forbidden(e)
                        | FetchChunkError::Permanent(e)
                        | FetchChunkError::Transient(e),
                    ) => return Err(e),
                }
            }
            Err(FetchChunkError::Transient(err)) => {
                if attempt == RETRY_BACKOFFS.len() {
                    let initial = first_err.unwrap_or_else(|| err.clone());
                    return Err(format!("{err} (after retry; initial: {initial})"));
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    Err("HTTP range fetch failed".into())
}

fn spawn_prefetch_thread(
    url: String,
    use_yt_range: bool,
    shared: Arc<(Mutex<PrefetchState>, Condvar)>,
    session_bytes: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) {
    let _ = thread::Builder::new()
        .name("ytm-prefetch".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let (lock, cvar) = &*shared;
                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                st.fatal_error = Some("Failed to initialize prefetch runtime".into());
                cvar.notify_all();
                return;
            };

            // Build a dedicated HTTP client bound to THIS thread's Tokio runtime so
            // pooled keep-alive sockets are never shared across parked runtimes.
            let client = {
                let _guard = rt.enter();
                match build_stream_http_client(stream_user_agent_for_url(&url)) {
                    Ok(c) => c,
                    Err(e) => {
                        let (lock, cvar) = &*shared;
                        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                        st.fatal_error =
                            Some(format!("Failed to initialize prefetch HTTP client: {e}"));
                        cvar.notify_all();
                        return;
                    }
                }
            };

            let (lock, cvar) = &*shared;
            loop {
                let (target_chunk, is_urgent, total_len) = {
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if st.closed || cancel.load(Ordering::Relaxed) {
                            return;
                        }

                        if let Some(urgent) = st.urgent_chunk {
                            if st.cache.contains(urgent) {
                                st.urgent_chunk = None;
                                cvar.notify_all();
                            } else {
                                break (urgent, true, st.total_len);
                            }
                        }

                        let max_chunk_opt = st
                            .total_len
                            .map(|t| t.div_ceil(CHUNK_SIZE as u64));
                        let mut next_prefetch = None;
                        for offset in 0..PREFETCH_AHEAD_CHUNKS {
                            let idx = st.prefetch_from.saturating_add(offset);
                            if max_chunk_opt.is_some_and(|max| idx >= max) {
                                break;
                            }
                            if !st.cache.contains(idx) {
                                next_prefetch = Some(idx);
                                break;
                            }
                        }

                        if let Some(idx) = next_prefetch {
                            break (idx, false, st.total_len);
                        }

                        st = cvar
                            .wait_timeout(st, Duration::from_millis(80))
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                };

                let start = target_chunk.saturating_mul(CHUNK_SIZE as u64);
                if let Some(total) = total_len
                    && start >= total
                {
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    st.cache.insert(target_chunk, Vec::new());
                    if st.urgent_chunk == Some(target_chunk) {
                        st.urgent_chunk = None;
                    }
                    cvar.notify_all();
                    continue;
                }

                let mut end = start.saturating_add(CHUNK_SIZE as u64).saturating_sub(1);
                let expected_len = if let Some(total) = total_len {
                    end = end.min(total.saturating_sub(1));
                    Some(end.saturating_sub(start).saturating_add(1) as usize)
                } else {
                    None
                };

                let res = fetch_chunk_with_retry(
                    &rt,
                    &client,
                    &url,
                    use_yt_range,
                    start,
                    end,
                    expected_len,
                    &cancel,
                );

                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                if st.closed || cancel.load(Ordering::Relaxed) {
                    return;
                }
                match res {
                    Ok((bytes, header_total)) => {
                        if st.total_len.is_none()
                            && let Some(t) = header_total
                        {
                            st.total_len = Some(t);
                        }
                        if !bytes.is_empty() {
                            session_bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        }
                        st.cache.insert(target_chunk, bytes);
                        if st.urgent_chunk == Some(target_chunk) {
                            st.urgent_chunk = None;
                            st.fatal_error = None;
                        }
                    }
                    Err(msg) => {
                        if is_urgent || st.urgent_chunk == Some(target_chunk) {
                            st.fatal_error = Some(msg);
                            st.urgent_chunk = None;
                        }
                        // Non-urgent prefetch failure is ignored until read cursor actually needs it.
                    }
                }
                cvar.notify_all();
            }
        });
}

enum StreamMode {
    /// Server supports range fetches; backed by background `ytm-prefetch` thread.
    Range {
        shared: Arc<(Mutex<PrefetchState>, Condvar)>,
    },
    /// Fallback for non-YouTube servers returning `200 OK` without Range support.
    Sequential {
        response: Mutex<Option<Response>>,
        rt: Arc<tokio::runtime::Runtime>,
        session_bytes: Arc<AtomicU64>,
        leftover: Vec<u8>,
        leftover_pos: usize,
    },
}

/// Incremental HTTP streaming reader with bounded memory usage (<= 3 MiB) and
/// background lookahead prefetching so reads rarely block on network round-trips.
struct HttpRangeReader {
    cancel: Arc<AtomicBool>,
    total_len: Option<u64>,
    pos: u64,
    seekable: bool,
    mime_type: Option<String>,
    mode: StreamMode,
}

impl HttpRangeReader {
    fn open(
        url: String,
        client: Client,
        rt: Arc<tokio::runtime::Runtime>,
        session_bytes: Arc<AtomicU64>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        if is_googlevideo_url(&url) {
            let total_len = parse_clen_from_url(&url);
            let first_end = total_len
                .map(|t| (CHUNK_SIZE as u64 - 1).min(t.saturating_sub(1)))
                .unwrap_or(CHUNK_SIZE as u64 - 1);
            let expected_first = total_len.map(|_| (first_end + 1) as usize);
            let range_url = build_yt_range_url(&url, 0, first_end);

            let mut last_err = String::new();
            let mut opened = None;
            for attempt in 0..2 {
                if attempt > 0 && !sleep_cancellable(INITIAL_RETRY_BACKOFF, &cancel) {
                    return Err("playback cancelled".to_string());
                }
                let ua = stream_user_agent_for_url(&url);
                let resp = match rt.block_on(run_cancellable(&cancel, async {
                    client
                        .get(&range_url)
                        .header(reqwest::header::USER_AGENT, ua)
                        .send()
                        .await
                })) {
                    Err(()) => return Err("playback cancelled".to_string()),
                    Ok(Err(e)) => {
                        last_err = format!("Stream request failed: {e}");
                        continue;
                    }
                    Ok(Ok(r)) => r,
                };

                let status = resp.status();
                if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                    last_err = format!("Stream HTTP error: {status}");
                    continue;
                }
                if !status.is_success() {
                    return Err(format!("Stream HTTP error: {status}"));
                }

                let mime_type = resp
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(extract_mime_base);

                let first_chunk = match rt.block_on(run_cancellable(&cancel, async {
                    resp.bytes().await
                })) {
                    Err(()) => return Err("playback cancelled".to_string()),
                    Ok(Err(e)) => {
                        last_err = format!("Failed reading initial stream chunk: {e}");
                        continue;
                    }
                    Ok(Ok(b)) => b.to_vec(),
                };

                if first_chunk.is_empty() {
                    last_err = "Stream returned empty initial audio chunk".to_string();
                    continue;
                }
                if let Err(msg) = validate_chunk_len(first_chunk.len(), expected_first) {
                    last_err = msg;
                    continue;
                }

                opened = Some((mime_type, first_chunk));
                break;
            }

            let (mime_type, first_chunk) = opened.ok_or(last_err)?;
            session_bytes.fetch_add(first_chunk.len() as u64, Ordering::Relaxed);

            let mut cache = ChunkCache::new(MAX_CACHED_CHUNKS);
            cache.insert(0, first_chunk);

            let shared = Arc::new((
                Mutex::new(PrefetchState {
                    cache,
                    urgent_chunk: None,
                    prefetch_from: 1,
                    total_len,
                    fatal_error: None,
                    closed: false,
                }),
                Condvar::new(),
            ));

            spawn_prefetch_thread(
                url,
                true,
                Arc::clone(&shared),
                session_bytes,
                Arc::clone(&cancel),
            );

            return Ok(Self {
                cancel,
                total_len,
                pos: 0,
                seekable: true,
                mime_type,
                mode: StreamMode::Range { shared },
            });
        }

        let range_header = format!("bytes=0-{}", CHUNK_SIZE - 1);
        let ua = stream_user_agent_for_url(&url);
        let resp = rt
            .block_on(run_cancellable(&cancel, async {
                client
                    .get(&url)
                    .header(reqwest::header::USER_AGENT, ua)
                    .header(RANGE, range_header)
                    .send()
                    .await
            }))
            .map_err(|()| "playback cancelled".to_string())?
            .map_err(|e| format!("Stream request failed: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(format!("Stream HTTP error: {status}"));
        }

        let mime_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(extract_mime_base);

        if status == StatusCode::PARTIAL_CONTENT {
            let total_len = resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total);

            let first_chunk = rt
                .block_on(run_cancellable(&cancel, async { resp.bytes().await }))
                .map_err(|()| "playback cancelled".to_string())?
                .map_err(|e| format!("Failed reading initial stream chunk: {e}"))?
                .to_vec();

            if first_chunk.is_empty() {
                return Err("Stream returned empty initial audio chunk".to_string());
            }
            let expected_first = total_len.map(|t| t.min(CHUNK_SIZE as u64) as usize);
            validate_chunk_len(first_chunk.len(), expected_first)?;
            session_bytes.fetch_add(first_chunk.len() as u64, Ordering::Relaxed);

            let mut cache = ChunkCache::new(MAX_CACHED_CHUNKS);
            cache.insert(0, first_chunk);

            let shared = Arc::new((
                Mutex::new(PrefetchState {
                    cache,
                    urgent_chunk: None,
                    prefetch_from: 1,
                    total_len,
                    fatal_error: None,
                    closed: false,
                }),
                Condvar::new(),
            ));

            spawn_prefetch_thread(
                url,
                false,
                Arc::clone(&shared),
                session_bytes,
                Arc::clone(&cancel),
            );

            Ok(Self {
                cancel,
                total_len,
                pos: 0,
                seekable: true,
                mime_type,
                mode: StreamMode::Range { shared },
            })
        } else {
            let total_len = resp.content_length();
            Ok(Self {
                cancel,
                total_len,
                pos: 0,
                seekable: false,
                mime_type,
                mode: StreamMode::Sequential {
                    response: Mutex::new(Some(resp)),
                    rt,
                    session_bytes,
                    leftover: Vec::new(),
                    leftover_pos: 0,
                },
            })
        }
    }

    fn mime_type(&self) -> Option<&str> {
        self.mime_type.as_deref()
    }
}

impl Drop for HttpRangeReader {
    fn drop(&mut self) {
        if let StreamMode::Range { shared } = &self.mode {
            let (lock, cvar) = &**shared;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            cvar.notify_all();
        }
    }
}

impl Read for HttpRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "playback cancelled",
            ));
        }
        if let Some(total) = self.total_len
            && self.pos >= total
        {
            return Ok(0);
        }

        match &mut self.mode {
            StreamMode::Range { shared } => {
                let chunk_idx = self.pos / CHUNK_SIZE as u64;
                let offset = (self.pos % CHUNK_SIZE as u64) as usize;
                let (lock, cvar) = &**shared;

                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                st.prefetch_from = chunk_idx.saturating_add(1);
                cvar.notify_all();

                let copied = loop {
                    if self.cancel.load(Ordering::Relaxed) || st.closed {
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "playback cancelled",
                        ));
                    }

                    if let Some(t) = st.total_len {
                        self.total_len = Some(t);
                    }

                    if let Some(chunk) = st.cache.get(chunk_idx) {
                        if offset >= chunk.len() {
                            break 0;
                        }
                        let avail = &chunk[offset..];
                        let n = avail.len().min(buf.len());
                        buf[..n].copy_from_slice(&avail[..n]);
                        break n;
                    }

                    if let Some(err) = st.fatal_error.take() {
                        return Err(io::Error::other(err));
                    }

                    st.urgent_chunk = Some(chunk_idx);
                    cvar.notify_all();
                    st = cvar
                        .wait_timeout(st, Duration::from_millis(80))
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                };

                drop(st);
                self.pos = self.pos.saturating_add(copied as u64);
                Ok(copied)
            }
            StreamMode::Sequential {
                response,
                rt,
                session_bytes,
                leftover,
                leftover_pos,
            } => {
                if *leftover_pos < leftover.len() {
                    let avail = &leftover[*leftover_pos..];
                    let n = avail.len().min(buf.len());
                    buf[..n].copy_from_slice(&avail[..n]);
                    *leftover_pos += n;
                    if *leftover_pos >= leftover.len() {
                        leftover.clear();
                        *leftover_pos = 0;
                    }
                    self.pos = self.pos.saturating_add(n as u64);
                    return Ok(n);
                }

                let guard = response
                    .get_mut()
                    .map_err(|_| io::Error::other("stream lock poisoned"))?;
                let Some(resp) = guard.as_mut() else {
                    return Ok(0);
                };

                match rt.block_on(async { resp.chunk().await }) {
                    Ok(Some(chunk)) => {
                        session_bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        let n = chunk.len().min(buf.len());
                        buf[..n].copy_from_slice(&chunk[..n]);
                        if n < chunk.len() {
                            leftover.clear();
                            leftover.extend_from_slice(&chunk[n..]);
                            *leftover_pos = 0;
                        }
                        self.pos = self.pos.saturating_add(n as u64);
                        Ok(n)
                    }
                    Ok(None) => {
                        *guard = None;
                        Ok(0)
                    }
                    Err(e) => Err(io::Error::other(format!("HTTP stream read failed: {e}"))),
                }
            }
        }
    }
}

impl Seek for HttpRangeReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if !self.seekable {
            let to_skip = match pos {
                SeekFrom::Current(0) => return Ok(self.pos),
                SeekFrom::Start(t) if t >= self.pos => t - self.pos,
                SeekFrom::Current(d) if d >= 0 => d as u64,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "HTTP stream does not support seeking",
                    ));
                }
            };
            if to_skip > MAX_FORWARD_SKIP_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "HTTP stream forward seek exceeds cap",
                ));
            }
            let mut remaining = to_skip;
            let mut discard = [0u8; 8192];
            while remaining > 0 {
                let want = (remaining as usize).min(discard.len());
                let n = self.read(&mut discard[..want])?;
                if n == 0 {
                    break;
                }
                remaining -= n as u64;
            }
            return Ok(self.pos);
        }

        let target: i128 = match pos {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
            SeekFrom::End(delta) => {
                let total = self.total_len.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "cannot seek from end without content length",
                    )
                })?;
                i128::from(total) + i128::from(delta)
            }
        };

        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to a negative position",
            ));
        }

        self.pos = target as u64;
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeReader {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.total_len
    }
}

enum TrackDecoder {
    Opus {
        decoder: Box<OpusDecoder>,
        channels: usize,
        pre_skip: usize,
        scratch: Vec<f32>,
    },
    Symphonia {
        decoder: Box<dyn SymphoniaCodec>,
    },
}

impl TrackDecoder {
    fn decode_packet(&mut self, packet: &symphonia::core::formats::Packet) -> Result<Option<(Vec<f32>, usize, u32)>, String> {
        match self {
            Self::Opus {
                decoder,
                channels,
                pre_skip,
                scratch,
            } => {
                let buf = packet.buf();
                if buf.is_empty() {
                    return Ok(None);
                }
                let frames = match decoder.decode(buf, OPUS_MAX_FRAME_SAMPLES, scratch) {
                    Ok(n) => n,
                    Err(_) => return Ok(None),
                };
                if frames == 0 {
                    return Ok(None);
                }
                let skip_frames = (*pre_skip).min(frames);
                *pre_skip -= skip_frames;
                let start = skip_frames * *channels;
                let end = frames * *channels;
                if start >= end {
                    return Ok(None);
                }
                Ok(Some((scratch[start..end].to_vec(), *channels, 48_000)))
            }
            Self::Symphonia { decoder } => match decoder.decode(packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    let channels = spec.channels.count().max(1);
                    let sample_rate = spec.rate.max(1);
                    let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                    sample_buf.copy_interleaved_ref(decoded);
                    let samples = sample_buf.samples().to_vec();
                    if samples.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some((samples, channels, sample_rate)))
                    }
                }
                Err(SymphoniaError::DecodeError(_)) => Ok(None),
                Err(e) => Err(format_symphonia_error(e)),
            },
        }
    }

    fn reset(&mut self) -> Result<(), String> {
        match self {
            Self::Opus {
                decoder,
                channels,
                pre_skip,
                ..
            } => {
                **decoder = OpusDecoder::new(48_000, *channels)
                    .map_err(|e| format!("Opus decoder reset failed: {e}"))?;
                *pre_skip = 0;
                Ok(())
            }
            Self::Symphonia { decoder } => {
                decoder.reset();
                Ok(())
            }
        }
    }
}

fn format_symphonia_error(err: SymphoniaError) -> String {
    match err {
        SymphoniaError::IoError(e) => format!("Audio decode failed (IO): {e}"),
        other => format!("Audio decode failed: {other}"),
    }
}

enum DecodeCommand {
    Seek {
        target: Duration,
        seek_gen: u64,
        ack: Sender<Result<(), String>>,
    },
}

struct DecodeState {
    format: Box<dyn FormatReader>,
    decoder: TrackDecoder,
    track_id: u32,
    current_gen: u64,
}

impl DecodeState {
    fn perform_seek(&mut self, target: Duration, seek_gen: u64) -> Result<(), String> {
        let res = match self.format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: target.into(),
                track_id: Some(self.track_id),
            },
        ) {
            Ok(_) => Ok(()),
            Err(_) => self
                .format
                .seek(
                    SeekMode::Accurate,
                    SeekTo::Time {
                        time: target.into(),
                        track_id: Some(self.track_id),
                    },
                )
                .map(|_| ())
                .map_err(format_symphonia_error),
        };
        if res.is_ok() {
            self.decoder.reset()?;
            self.current_gen = seek_gen;
        }
        res
    }
}

fn run_decode_thread(
    mut state: DecodeState,
    pcm_tx: Sender<(u64, Vec<f32>)>,
    seek_rx: Receiver<DecodeCommand>,
    cancel: Arc<AtomicBool>,
    decode_error: Arc<Mutex<Option<String>>>,
) {
    let record_err = |msg: String| {
        if !cancel.load(Ordering::Relaxed) {
            let mut slot = decode_error.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(msg);
            }
        }
    };

    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }

        // Handle any pending seek immediately before reading the next packet.
        if let Ok(DecodeCommand::Seek {
            target,
            seek_gen,
            ack,
        }) = seek_rx.try_recv()
        {
            let res = state.perform_seek(target, seek_gen);
            let _ = ack.send(res);
            continue;
        }

        let packet = match state.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) => {
                if e.kind() != io::ErrorKind::UnexpectedEof {
                    record_err(format!("{e}"));
                }
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                let _ = state.decoder.reset();
                continue;
            }
            Err(e) => {
                record_err(format!("{e}"));
                break;
            }
        };

        if packet.track_id() != state.track_id {
            continue;
        }

        let pcm = match state.decoder.decode_packet(&packet) {
            Ok(Some((samples, _, _))) => samples,
            Ok(None) => continue,
            Err(e) => {
                record_err(e);
                break;
            }
        };

        // Never deadlock on a full PCM queue when a seek command arrives.
        let mut pending = Some((state.current_gen, pcm));
        while let Some(msg) = pending.take() {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            select! {
                send(pcm_tx, msg) -> res => {
                    if res.is_err() {
                        return;
                    }
                }
                recv(seek_rx) -> cmd => {
                    if let Ok(DecodeCommand::Seek { target, seek_gen, ack }) = cmd {
                        let res = state.perform_seek(target, seek_gen);
                        let _ = ack.send(res);
                        // Drop stale pre-seek PCM packet.
                        break;
                    }
                    return;
                }
            }
        }
    }
}

/// Real-time-safe `rodio::Source` reading pre-decoded `f32` PCM chunks from `ytm-decode`.
struct BufferedAudioSource {
    pcm_rx: Receiver<(u64, Vec<f32>)>,
    seek_tx: Sender<DecodeCommand>,
    cancel: Arc<AtomicBool>,
    seek_gen: u64,
    current: Vec<f32>,
    cursor: usize,
    channels: ChannelCount,
    sample_rate: SampleRate,
    total_duration: Option<Duration>,
}

impl Drop for BufferedAudioSource {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Iterator for BufferedAudioSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        loop {
            if self.cursor < self.current.len() {
                let s = self.current[self.cursor];
                self.cursor += 1;
                return Some(s);
            }
            let (chunk_gen, buf) = self.pcm_rx.recv().ok()?;
            if chunk_gen != self.seek_gen {
                continue;
            }
            self.current = buf;
            self.cursor = 0;
        }
    }
}

impl Source for BufferedAudioSource {
    #[inline]
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    #[inline]
    fn channels(&self) -> ChannelCount {
        self.channels
    }

    #[inline]
    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let next_gen = self.seek_gen.wrapping_add(1);
        let (ack_tx, ack_rx) = bounded(1);
        self.seek_tx
            .send(DecodeCommand::Seek {
                target: pos,
                seek_gen: next_gen,
                ack: ack_tx,
            })
            .map_err(|_| SeekError::Other(Arc::new(io::Error::other("decode thread closed"))))?;

        // Drain stale PCM frames while waiting for seek ack so `ytm-decode` never blocks.
        let seek_result = loop {
            select! {
                recv(ack_rx) -> res => {
                    break res.map_err(|_| "decode thread closed during seek".to_string())
                        .and_then(|r| r);
                }
                recv(self.pcm_rx) -> _ => {
                    // Discard pre-seek chunk.
                }
            }
        };

        if let Err(msg) = seek_result {
            return Err(SeekError::Other(Arc::new(io::Error::other(msg))));
        }

        self.seek_gen = next_gen;
        self.current.clear();
        self.cursor = 0;
        Ok(())
    }
}

fn open_buffered_source(
    reader: HttpRangeReader,
    cancel: Arc<AtomicBool>,
    decode_error: Arc<Mutex<Option<String>>>,
) -> Result<(BufferedAudioSource, Option<Duration>), String> {
    let mut hint = Hint::new();
    if let Some(mime) = reader.mime_type() {
        hint.mime_type(mime);
        if mime.contains("webm") {
            hint.with_extension("webm");
        } else if mime.contains("mp4") {
            hint.with_extension("m4a");
        } else if mime.contains("mpeg") {
            hint.with_extension("mp3");
        } else if mime.contains("ogg") {
            hint.with_extension("ogg");
        }
    }

    let mss = MediaSourceStream::new(Box::new(reader), Default::default());
    let format_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut probed = symphonia::default::get_probe()
        .format(&hint, mss, &format_opts, &MetadataOptions::default())
        .map_err(format_symphonia_error)?;

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "No supported audio track found".to_string())?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();

    let total_duration: Option<Duration> = codec_params
        .time_base
        .zip(codec_params.n_frames)
        .map(|(tb, frames)| tb.calc_time(frames).into())
        .filter(|d: &Duration| !d.is_zero());

    let mut decoder = if codec_params.codec == CODEC_TYPE_OPUS {
        let channels = codec_params
            .channels
            .map(|c| c.count().clamp(1, 2))
            .unwrap_or(2);
        let pre_skip = codec_params.delay.unwrap_or(0) as usize;
        let opus = OpusDecoder::new(48_000, channels)
            .map_err(|e| format!("Opus decoder init failed: {e}"))?;
        TrackDecoder::Opus {
            decoder: Box::new(opus),
            channels,
            pre_skip,
            scratch: vec![0.0f32; OPUS_MAX_FRAME_SAMPLES * channels],
        }
    } else {
        let sym_dec = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(format_symphonia_error)?;
        TrackDecoder::Symphonia { decoder: sym_dec }
    };

    // Decode the first packet synchronously to verify codec & detect exact PCM spec.
    let (first_pcm, channels_usize, sample_rate_u32) = loop {
        let packet = probed
            .format
            .next_packet()
            .map_err(format_symphonia_error)?;
        if packet.track_id() != track_id {
            continue;
        }
        if let Some(res) = decoder.decode_packet(&packet)? {
            break res;
        }
    };

    let channels = ChannelCount::new(channels_usize.max(1).min(u16::MAX as usize) as u16)
        .ok_or_else(|| "Invalid audio channel count".to_string())?;
    let sample_rate = SampleRate::new(sample_rate_u32.max(1))
        .ok_or_else(|| "Invalid audio sample rate".to_string())?;

    let (pcm_tx, pcm_rx) = bounded::<(u64, Vec<f32>)>(PCM_CHANNEL_CAPACITY);
    let (seek_tx, seek_rx) = unbounded::<DecodeCommand>();
    let _ = pcm_tx.send((0, first_pcm));

    let decode_state = DecodeState {
        format: probed.format,
        decoder,
        track_id,
        current_gen: 0,
    };
    let decode_cancel = Arc::clone(&cancel);
    thread::Builder::new()
        .name("ytm-decode".into())
        .spawn(move || {
            run_decode_thread(decode_state, pcm_tx, seek_rx, decode_cancel, decode_error)
        })
        .map_err(|e| format!("Failed to spawn audio decode thread: {e}"))?;

    Ok((
        BufferedAudioSource {
            pcm_rx,
            seek_tx,
            cancel,
            seek_gen: 0,
            current: Vec::new(),
            cursor: 0,
            channels,
            sample_rate,
            total_duration,
        },
        total_duration,
    ))
}

enum AudioCommand {
    PlayUrl {
        generation: u64,
        track_id: String,
        url: String,
        duration_sec: u32,
        loudness_db: Option<f32>,
    },
    Pause,
    Resume,
    TogglePlay,
    Seek(f32),
    SetVolume(f32),
    SetNormalizeVolume(bool),
    Stop {
        generation: u64,
    },
    Shutdown,
}

#[derive(Default)]
struct SharedAudioState {
    generation: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    snapshot: AudioSnapshot,
}

/// Public handle to the dedicated background audio engine thread.
pub struct AudioEngine {
    cmd_tx: Sender<AudioCommand>,
    state: Arc<Mutex<SharedAudioState>>,
    session_bytes: Arc<AtomicU64>,
    worker: Option<JoinHandle<()>>,
}

impl AudioEngine {
    /// Spawns the dedicated audio worker thread and returns a non-blocking handle.
    pub fn new(session_bytes: Arc<AtomicU64>) -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let state = Arc::new(Mutex::new(SharedAudioState::default()));

        let worker_state = Arc::clone(&state);
        let worker_bytes = Arc::clone(&session_bytes);
        let worker = thread::Builder::new()
            .name("ytm-audio".into())
            .spawn(move || audio_worker_loop(cmd_rx, worker_state, worker_bytes))
            .ok();

        Self {
            cmd_tx,
            state,
            session_bytes,
            worker,
        }
    }

    /// Starts streaming and playing `url` incrementally with bounded prefetch & PCM buffering.
    pub fn play_url(
        &self,
        track_id: String,
        url: String,
        duration_sec: u32,
        loudness_db: Option<f32>,
    ) {
        let generation = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev_cancel) = st.active_cancel.take() {
                prev_cancel.store(true, Ordering::Relaxed);
            }
            st.generation = st.generation.wrapping_add(1);
            st.snapshot.track_id = Some(track_id.clone());
            st.snapshot.is_playing = true;
            st.snapshot.position_sec = 0.0;
            st.snapshot.duration_sec = duration_sec;
            st.snapshot.track_ended = false;
            st.snapshot.error = None;
            st.snapshot.interrupted_at_sec = None;
            st.generation
        };

        let _ = self.cmd_tx.send(AudioCommand::PlayUrl {
            generation,
            track_id,
            url,
            duration_sec,
            loudness_db,
        });
    }

    /// Pauses playback if currently playing.
    #[allow(dead_code)]
    pub fn pause(&self) {
        let _ = self.cmd_tx.send(AudioCommand::Pause);
    }

    /// Resumes playback if currently paused.
    #[allow(dead_code)]
    pub fn resume(&self) {
        let _ = self.cmd_tx.send(AudioCommand::Resume);
    }

    /// Toggles between playing and paused states.
    #[allow(dead_code)]
    pub fn toggle_play(&self) {
        let _ = self.cmd_tx.send(AudioCommand::TogglePlay);
    }

    /// Best-effort seek to `sec` seconds; never panics if the stream is not seekable.
    #[allow(dead_code)]
    pub fn seek(&self, sec: f32) {
        let clamped = if sec.is_finite() { sec.max(0.0) } else { 0.0 };
        let _ = self.cmd_tx.send(AudioCommand::Seek(clamped));
    }

    /// Sets playback volume, clamped to `0.0..=1.0`.
    #[allow(dead_code)]
    pub fn set_volume(&self, vol: f32) {
        let _ = self.cmd_tx.send(AudioCommand::SetVolume(clamp_volume(vol)));
    }

    /// Enables or disables real-time `loudnessDb` volume normalization.
    pub fn set_normalize_volume(&self, enabled: bool) {
        let _ = self.cmd_tx.send(AudioCommand::SetNormalizeVolume(enabled));
    }

    /// Stops playback and clears the active track.
    #[allow(dead_code)]
    pub fn stop(&self) {
        let generation = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev_cancel) = st.active_cancel.take() {
                prev_cancel.store(true, Ordering::Relaxed);
            }
            st.generation = st.generation.wrapping_add(1);
            st.snapshot.is_playing = false;
            st.snapshot.position_sec = 0.0;
            st.snapshot.track_ended = false;
            st.snapshot.error = None;
            st.snapshot.interrupted_at_sec = None;
            st.generation
        };
        let _ = self.cmd_tx.send(AudioCommand::Stop { generation });
    }

    /// Returns a cheap cloned snapshot of the current audio state for the UI thread.
    pub fn snapshot(&self) -> AudioSnapshot {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .clone()
    }

    /// Returns total downloaded audio bytes for the current session.
    #[allow(dead_code)]
    pub fn session_bytes(&self) -> u64 {
        self.session_bytes.load(Ordering::Relaxed)
    }

    /// Returns a clone of the shared session byte counter.
    #[allow(dead_code)]
    pub fn session_bytes_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.session_bytes)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(AudioCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

struct WorkerContext {
    sink: Option<MixerDeviceSink>,
    player: Option<Player>,
    active_cancel: Option<Arc<AtomicBool>>,
    active_decode_error: Option<Arc<Mutex<Option<String>>>>,
    active_generation: u64,
    has_active_track: bool,
    volume: f32,
    normalize_volume: bool,
    current_loudness_db: Option<f32>,
    duration_sec: u32,
    client: Option<Client>,
    rt: Option<Arc<tokio::runtime::Runtime>>,
}

impl WorkerContext {
    fn new() -> Self {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .map(Arc::new);

        let client = {
            let _guard = rt.as_ref().map(|r| r.enter());
            build_stream_http_client(STREAM_USER_AGENT).ok()
        };

        Self {
            sink: None,
            player: None,
            active_cancel: None,
            active_decode_error: None,
            active_generation: 0,
            has_active_track: false,
            volume: 0.72,
            normalize_volume: false,
            current_loudness_db: None,
            duration_sec: 0,
            client,
            rt,
        }
    }

    fn effective_volume(&self) -> f32 {
        (self.volume * loudness_gain(self.current_loudness_db, self.normalize_volume))
            .clamp(0.0, 1.5)
    }

    fn ensure_sink(&mut self) -> Result<&MixerDeviceSink, String> {
        if self.sink.is_none() {
            let mut sink = DeviceSinkBuilder::open_default_sink()
                .map_err(|e| format!("Audio output device unavailable: {e}"))?;
            sink.log_on_drop(false);
            self.sink = Some(sink);
        }
        self.sink
            .as_ref()
            .ok_or_else(|| "Audio output device unavailable".to_string())
    }

    fn stop_active(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.active_decode_error = None;
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.has_active_track = false;
    }
}

fn audio_worker_loop(
    cmd_rx: Receiver<AudioCommand>,
    state: Arc<Mutex<SharedAudioState>>,
    session_bytes: Arc<AtomicU64>,
) {
    let mut ctx = WorkerContext::new();

    loop {
        match cmd_rx.recv_timeout(WORKER_POLL_INTERVAL) {
            Ok(mut cmd) => {
                // Coalesce queued PlayUrl / Stop / Shutdown commands so rapid clicks skip stale opens.
                if matches!(cmd, AudioCommand::PlayUrl { .. }) {
                    while let Ok(next_cmd) = cmd_rx.try_recv() {
                        match next_cmd {
                            AudioCommand::SetVolume(vol) => {
                                ctx.volume = clamp_volume(vol);
                            }
                            AudioCommand::SetNormalizeVolume(enabled) => {
                                ctx.normalize_volume = enabled;
                            }
                            AudioCommand::PlayUrl { .. } | AudioCommand::Stop { .. } => {
                                cmd = next_cmd;
                            }
                            AudioCommand::Shutdown => {
                                cmd = AudioCommand::Shutdown;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                if handle_command(cmd, &mut ctx, &state, &session_bytes) {
                    break;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }

        // Poll active playback position & detect natural end-of-track vs mid-song error.
        if ctx.has_active_track
            && let Some(player) = ctx.player.as_ref()
        {
            if player.empty() {
                let decode_err = ctx
                    .active_decode_error
                    .as_ref()
                    .and_then(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take());
                ctx.has_active_track = false;
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.generation == ctx.active_generation {
                    st.snapshot.is_playing = false;
                    if let Some(err) = decode_err {
                        st.snapshot.track_ended = false;
                        st.snapshot.error = Some(err);
                        st.snapshot.interrupted_at_sec = Some(st.snapshot.position_sec);
                    } else {
                        st.snapshot.track_ended = true;
                        st.snapshot.interrupted_at_sec = None;
                        if st.snapshot.duration_sec > 0 {
                            st.snapshot.position_sec = st.snapshot.duration_sec as f32;
                        }
                    }
                }
            } else {
                let pos = player.get_pos().as_secs_f32();
                let playing = !player.is_paused();
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.generation == ctx.active_generation {
                    st.snapshot.position_sec = pos;
                    st.snapshot.is_playing = playing;
                }
            }
        }
    }

    ctx.stop_active();
    ctx.sink = None;
}

/// Returns `true` when the worker loop should shut down.
fn handle_command(
    cmd: AudioCommand,
    ctx: &mut WorkerContext,
    state: &Arc<Mutex<SharedAudioState>>,
    session_bytes: &Arc<AtomicU64>,
) -> bool {
    match cmd {
        AudioCommand::PlayUrl {
            generation,
            track_id,
            url,
            duration_sec,
            loudness_db,
        } => {
            let cancel = Arc::new(AtomicBool::new(false));
            let decode_error = Arc::new(Mutex::new(None));
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.generation != generation {
                    return false;
                }
                st.active_cancel = Some(Arc::clone(&cancel));
            }

            ctx.stop_active();
            ctx.active_generation = generation;
            ctx.duration_sec = duration_sec;
            ctx.current_loudness_db = loudness_db;

            let open_cancel = Arc::clone(&cancel);
            let open_err = Arc::clone(&decode_error);
            let result: Result<(Player, u32), String> =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let client = ctx
                        .client
                        .clone()
                        .ok_or_else(|| "HTTP client initialization failed".to_string())?;
                    let rt = ctx
                        .rt
                        .clone()
                        .ok_or_else(|| "Audio async runtime initialization failed".to_string())?;

                    let reader = HttpRangeReader::open(
                        url,
                        client,
                        rt,
                        Arc::clone(session_bytes),
                        Arc::clone(&open_cancel),
                    )?;

                    let (source, probed_duration) =
                        open_buffered_source(reader, Arc::clone(&open_cancel), open_err)?;

                    let resolved_duration = if duration_sec > 0 {
                        duration_sec
                    } else {
                        probed_duration
                            .map(|d| d.as_secs().min(u64::from(u32::MAX)) as u32)
                            .unwrap_or(0)
                    };

                    let sink = ctx.ensure_sink()?;
                    let player = Player::connect_new(sink.mixer());
                    player.set_volume(ctx.effective_volume());
                    player.append(source);
                    player.play();

                    Ok((player, resolved_duration))
                }))
                .unwrap_or_else(|_| Err("Audio decoder panic (ditangkap aman)".to_string()));

            match result {
                Ok((player, resolved_duration)) => {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.generation == generation {
                        ctx.player = Some(player);
                        ctx.active_cancel = Some(cancel);
                        ctx.active_decode_error = Some(decode_error);
                        ctx.has_active_track = true;
                        ctx.duration_sec = resolved_duration;

                        st.snapshot.track_id = Some(track_id);
                        st.snapshot.is_playing = true;
                        st.snapshot.position_sec = 0.0;
                        st.snapshot.duration_sec = resolved_duration;
                        st.snapshot.track_ended = false;
                        st.snapshot.error = None;
                        st.snapshot.interrupted_at_sec = None;
                    } else {
                        cancel.store(true, Ordering::Relaxed);
                        player.stop();
                    }
                }
                Err(err) => {
                    cancel.store(true, Ordering::Relaxed);
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.generation == generation {
                        st.active_cancel = None;
                        st.snapshot.is_playing = false;
                        if err != "playback cancelled" {
                            st.snapshot.error = Some(err);
                        }
                    }
                }
            }
            false
        }
        AudioCommand::Pause => {
            if let Some(player) = ctx.player.as_ref() {
                player.pause();
            }
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.snapshot.is_playing = false;
            false
        }
        AudioCommand::Resume => {
            if let Some(player) = ctx.player.as_ref() {
                player.play();
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.snapshot.is_playing = true;
            }
            false
        }
        AudioCommand::TogglePlay => {
            if let Some(player) = ctx.player.as_ref() {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if player.is_paused() {
                    player.play();
                    st.snapshot.is_playing = true;
                } else {
                    player.pause();
                    st.snapshot.is_playing = false;
                }
            }
            false
        }
        AudioCommand::Seek(sec) => {
            let max_sec = if ctx.duration_sec > 0 {
                ctx.duration_sec as f32
            } else {
                sec
            };
            let target = sec.clamp(0.0, max_sec);
            let mut seek_ok = false;
            if let Some(player) = ctx.player.as_ref() {
                seek_ok = player.try_seek(Duration::from_secs_f32(target)).is_ok();
            }
            if seek_ok {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.snapshot.position_sec = target;
            }
            false
        }
        AudioCommand::SetVolume(vol) => {
            ctx.volume = clamp_volume(vol);
            if let Some(player) = ctx.player.as_ref() {
                player.set_volume(ctx.effective_volume());
            }
            false
        }
        AudioCommand::SetNormalizeVolume(enabled) => {
            ctx.normalize_volume = enabled;
            if let Some(player) = ctx.player.as_ref() {
                player.set_volume(ctx.effective_volume());
            }
            false
        }
        AudioCommand::Stop { generation } => {
            ctx.stop_active();
            ctx.active_generation = generation;
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if st.generation == generation {
                st.snapshot.is_playing = false;
                st.snapshot.position_sec = 0.0;
                st.snapshot.track_ended = false;
                st.snapshot.error = None;
            }
            false
        }
        AudioCommand::Shutdown => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn audio_snapshot_defaults_and_progress() {
        let snap = AudioSnapshot::default();
        assert_eq!(snap.track_id, None);
        assert!(!snap.is_playing);
        assert_eq!(snap.position_sec, 0.0);
        assert_eq!(snap.duration_sec, 0);
        assert!(!snap.track_ended);
        assert_eq!(snap.error, None);
        assert_eq!(snap.interrupted_at_sec, None);
        assert_eq!(snap.progress(), 0.0);

        let mid = AudioSnapshot {
            track_id: Some("abc123".into()),
            is_playing: true,
            position_sec: 60.0,
            duration_sec: 240,
            track_ended: false,
            error: None,
            interrupted_at_sec: None,
        };
        assert!((mid.progress() - 0.25).abs() < f32::EPSILON);

        let past_end = AudioSnapshot {
            position_sec: 300.0,
            duration_sec: 240,
            ..mid
        };
        assert_eq!(past_end.progress(), 1.0);
    }

    #[test]
    fn validates_chunk_length_and_rejects_truncation() {
        assert!(validate_chunk_len(262_144, Some(262_144)).is_ok());
        assert!(validate_chunk_len(128, None).is_ok());
        assert!(validate_chunk_len(100, Some(200)).is_err());
        assert_eq!(RETRY_BACKOFFS.len(), 3);
    }

    #[test]
    fn volume_clamping_handles_bounds_and_nan() {
        assert_eq!(clamp_volume(-0.5), 0.0);
        assert_eq!(clamp_volume(0.0), 0.0);
        assert_eq!(clamp_volume(0.72), 0.72);
        assert_eq!(clamp_volume(1.0), 1.0);
        assert_eq!(clamp_volume(2.5), 1.0);
        assert_eq!(clamp_volume(f32::NAN), 0.0);
        assert_eq!(clamp_volume(f32::NEG_INFINITY), 0.0);
        assert_eq!(clamp_volume(f32::INFINITY), 1.0);
    }

    #[test]
    fn loudness_gain_handles_bounds_and_toggle() {
        assert_eq!(loudness_gain(Some(6.0), false), 1.0);
        assert_eq!(loudness_gain(None, true), 1.0);
        assert_eq!(loudness_gain(Some(f32::NAN), true), 1.0);
        let reduced = loudness_gain(Some(6.0), true);
        assert!((reduced - 0.501_187).abs() < 0.001, "got {reduced}");
        assert_eq!(loudness_gain(Some(-4.0), true), 1.5);
        assert_eq!(loudness_gain(Some(20.0), true), 0.25);
    }

    #[test]
    fn counting_reader_tracks_bytes_and_supports_seek() {
        let data = b"ytm-rust-audio-stream-bytes".to_vec();
        let counter = Arc::new(AtomicU64::new(0));
        let mut reader = CountingReader::new(Cursor::new(data.clone()), Arc::clone(&counter));

        let mut buf = [0u8; 8];
        let n1 = reader.read(&mut buf).unwrap();
        assert_eq!(n1, 8);
        assert_eq!(&buf, b"ytm-rust");
        assert_eq!(counter.load(Ordering::Relaxed), 8);
        assert_eq!(reader.bytes_read(), 8);

        let pos = reader.seek(SeekFrom::Start(0)).unwrap();
        assert_eq!(pos, 0);

        let mut all = Vec::new();
        let n2 = reader.read_to_end(&mut all).unwrap();
        assert_eq!(n2, data.len());
        assert_eq!(all, data);
        assert_eq!(counter.load(Ordering::Relaxed), 8 + data.len() as u64);

        // Reading at EOF does not add bytes.
        let n3 = reader.read(&mut buf).unwrap();
        assert_eq!(n3, 0);
        assert_eq!(counter.load(Ordering::Relaxed), 8 + data.len() as u64);
    }

    #[test]
    fn parses_content_range_and_mime_type() {
        assert_eq!(
            parse_content_range_total("bytes 0-131071/4194304"),
            Some(4_194_304)
        );
        assert_eq!(parse_content_range_total("bytes 0-100/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);

        assert_eq!(
            extract_mime_base("audio/mp4; codecs=\"mp4a.40.2\""),
            Some("audio/mp4".to_string())
        );
        assert_eq!(
            extract_mime_base("Audio/MPEG"),
            Some("audio/mpeg".to_string())
        );
        assert_eq!(extract_mime_base("  "), None);
    }

    #[test]
    fn chunk_cache_enforces_bound_and_lru_order() {
        let mut cache = ChunkCache::new(3);
        cache.insert(0, vec![0; 4]);
        cache.insert(1, vec![1; 4]);
        cache.insert(2, vec![2; 4]);
        assert_eq!(cache.len(), 3);

        // Touch chunk 0 so chunk 1 becomes the oldest.
        assert!(cache.get(0).is_some());

        // Inserting chunk 3 must evict chunk 1 (not chunk 0).
        cache.insert(3, vec![3; 4]);
        assert_eq!(cache.len(), 3);
        assert!(cache.get(1).is_none());
        assert!(cache.get(0).is_some());
        assert!(cache.get(2).is_some());
        assert!(cache.get(3).is_some());
    }

    #[test]
    fn detects_googlevideo_and_builds_range_urls() {
        let yt_url = "https://rr3---sn-abc.googlevideo.com/videoplayback?expire=123&clen=4194304&mime=audio%2Fmp4";
        assert!(is_googlevideo_url(yt_url));
        assert!(is_googlevideo_url("https://example.com/videoplayback?id=1"));
        assert!(!is_googlevideo_url("https://example.com/audio.mp3"));

        assert_eq!(parse_clen_from_url(yt_url), Some(4_194_304));
        assert_eq!(
            parse_clen_from_url("https://rr1.googlevideo.com/videoplayback?clen=999#frag"),
            Some(999)
        );
        assert_eq!(
            parse_clen_from_url("https://rr1.googlevideo.com/videoplayback?id=1"),
            None
        );

        assert_eq!(
            build_yt_range_url(yt_url, 0, 131_071),
            "https://rr3---sn-abc.googlevideo.com/videoplayback?expire=123&clen=4194304&mime=audio%2Fmp4&range=0-131071"
        );
        assert_eq!(
            build_yt_range_url(
                "https://rr1.googlevideo.com/videoplayback?id=1&range=0-10&clen=500#top",
                131_072,
                262_143
            ),
            "https://rr1.googlevideo.com/videoplayback?id=1&clen=500&range=131072-262143#top"
        );
        assert_eq!(
            build_yt_range_url("https://rr1.googlevideo.com/videoplayback", 0, 99),
            "https://rr1.googlevideo.com/videoplayback?range=0-99"
        );
    }

    #[test]
    #[ignore]
    fn diag_live_stream() {
        let rt = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio rt"),
        );
        let client = {
            let _guard = rt.enter();
            Client::builder()
                .user_agent(STREAM_USER_AGENT)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .build()
                .expect("reqwest client")
        };

        let video_id = "LyorMhAGkxE";
        let mut visitor_data: Option<String> = None;

        for quality in [
            crate::model::AudioQuality::Normal,
            crate::model::AudioQuality::Low,
        ] {
            let resolved = rt
                .block_on(async {
                    crate::api::resolve_stream_visionos(
                        &client,
                        &mut visitor_data,
                        video_id,
                        quality,
                    )
                    .await
                })
                .unwrap_or_else(|e| panic!("VISIONOS resolve failed for {quality:?}: {e}"));
            println!(
                "[RESOLVED {quality:?}] mime={} bitrate={} duration={} size={}",
                resolved.mime, resolved.bitrate_bps, resolved.duration_sec, resolved.size_bytes
            );

            let cancel = Arc::new(AtomicBool::new(false));
            let reader = HttpRangeReader::open(
                resolved.url,
                client.clone(),
                Arc::clone(&rt),
                Arc::new(AtomicU64::new(0)),
                Arc::clone(&cancel),
            )
            .unwrap_or_else(|e| panic!("HttpRangeReader::open failed for {quality:?}: {e}"));

            let (mut source, probed_dur) =
                open_buffered_source(reader, cancel, Arc::new(Mutex::new(None)))
                    .unwrap_or_else(|e| panic!("open_buffered_source failed for {quality:?}: {e}"));

            assert_eq!(
                source.sample_rate().get(),
                48_000,
                "Expected 48 kHz Opus for {quality:?}"
            );
            assert_eq!(
                source.channels().get(),
                2,
                "Expected stereo output for {quality:?}"
            );

            let mut peak_init = 0.0f32;
            let mut initial_samples = 0usize;
            for _ in 0..50_000 {
                if let Some(s) = source.next() {
                    peak_init = peak_init.max(s.abs());
                    initial_samples += 1;
                } else {
                    break;
                }
            }
            assert!(
                initial_samples >= 50_000,
                "Expected 50000 initial samples for {quality:?}, got {initial_samples}"
            );

            // Check 60s (mid-track past any silent intro and well past chunk 0).
            source
                .try_seek(Duration::from_secs(60))
                .unwrap_or_else(|e| panic!("try_seek(60s) failed for {quality:?}: {e:?}"));

            let mut peak_seek = 0.0f32;
            let mut after_seek_samples = 0usize;
            for _ in 0..20_000 {
                if let Some(s) = source.next() {
                    peak_seek = peak_seek.max(s.abs());
                    after_seek_samples += 1;
                } else {
                    break;
                }
            }
            assert!(
                after_seek_samples >= 20_000,
                "Expected 20000 samples after 60s seek for {quality:?}, got {after_seek_samples}"
            );
            assert!(
                peak_seek > 0.01,
                "Expected non-silent audio after 60s seek for {quality:?}, peak={peak_seek}"
            );

            println!(
                "[DECODE OK {quality:?}] sr={} ch={} dur={probed_dur:?} init={initial_samples} peak_init={peak_init:.4} seek60={after_seek_samples} peak_seek={peak_seek:.4}",
                source.sample_rate().get(),
                source.channels().get()
            );
        }
    }
}
