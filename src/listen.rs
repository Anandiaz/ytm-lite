//! Lightweight pure-Rust LAN / Tailscale Listen Together sync over TCP + NDJSON.
//!
//! Zero overhead when inactive: the `ytm-listen` Tokio `current_thread` worker thread
//! is spawned only when hosting or joining a room and torn down immediately on leave.

use std::net::UdpSocket;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc as tmpsc, watch};

pub const DEFAULT_LISTEN_PORT: u16 = 38471;
const MAX_LINE_BYTES: usize = 4096;
const MAX_PEERS: usize = 16;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RELAY_TIMEOUT: Duration = Duration::from_secs(6);
const RELAY_LEAVE_TIMEOUT: Duration = Duration::from_secs(2);
const RELAY_HOST_HEARTBEAT: Duration = Duration::from_secs(4);
const RELAY_GUEST_POLL: Duration = Duration::from_secs(2);
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Debug, Clone, PartialEq)]
pub struct ListenSyncState {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration_sec: u32,
    pub thumbnail_url: Option<String>,
    pub position_sec: f32,
    pub is_playing: bool,
    pub sent_at_ms: u64,
}

#[derive(Debug, Clone)]
pub enum ListenEvent {
    HostStarted {
        invite: String,
        room_code: String,
        port: u16,
    },
    Joined {
        invite: String,
        room_code: String,
    },
    MembersUpdated(Vec<String>),
    SyncReceived(ListenSyncState),
    #[allow(dead_code)]
    Status(String),
    Error(String),
    Disconnected(String),
}

enum HostControl {
    BroadcastSync(ListenSyncState),
    Stop,
}

pub struct ListenManager {
    evt_rx: Option<Receiver<ListenEvent>>,
    ctrl_tx: Option<tmpsc::UnboundedSender<HostControl>>,
    stop_tx: Option<watch::Sender<bool>>,
    worker: Option<JoinHandle<()>>,
}

impl Default for ListenManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ListenManager {
    pub fn new() -> Self {
        Self {
            evt_rx: None,
            ctrl_tx: None,
            stop_tx: None,
            worker: None,
        }
    }

    pub fn start_host(&mut self, port: u16, display_name: String) {
        self.leave();

        let room_code = generate_room_code();
        let host_name = sanitize_name(&display_name, "Host");
        let (evt_tx, evt_rx) = mpsc::channel();
        let (ctrl_tx, ctrl_rx) = tmpsc::unbounded_channel();
        let (stop_tx, stop_rx) = watch::channel(false);

        let worker = thread::Builder::new()
            .name("ytm-listen".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = evt_tx.send(ListenEvent::Error(
                        "Gagal memulai runtime Listen Together.".into(),
                    ));
                    return;
                };
                rt.block_on(run_host(port, room_code, host_name, evt_tx, ctrl_rx, stop_rx));
            })
            .ok();

        self.evt_rx = Some(evt_rx);
        self.ctrl_tx = Some(ctrl_tx);
        self.stop_tx = Some(stop_tx);
        self.worker = worker;
    }

    pub fn join(&mut self, raw_invite: &str, display_name: String) -> Result<(), String> {
        let (addr, room_code) = parse_invite(raw_invite)?;
        let invite = format!("{addr}#{room_code}");
        let guest_name = sanitize_name(&display_name, "Pendengar");

        self.leave();

        let (evt_tx, evt_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = watch::channel(false);

        let worker = thread::Builder::new()
            .name("ytm-listen".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = evt_tx.send(ListenEvent::Error(
                        "Gagal memulai runtime Listen Together.".into(),
                    ));
                    return;
                };
                rt.block_on(run_guest(
                    addr, room_code, invite, guest_name, evt_tx, stop_rx,
                ));
            })
            .ok();

        self.evt_rx = Some(evt_rx);
        self.ctrl_tx = None;
        self.stop_tx = Some(stop_tx);
        self.worker = worker;
        Ok(())
    }

    pub fn start_host_relay(
        &mut self,
        relay_url: &str,
        display_name: String,
    ) -> Result<(), String> {
        let base_url = normalize_relay_url(relay_url)?;
        let room_code = generate_room_code();
        let host_token = generate_host_token();
        let host_name = sanitize_name(&display_name, "Host");

        self.leave();

        let (evt_tx, evt_rx) = mpsc::channel();
        let (ctrl_tx, ctrl_rx) = tmpsc::unbounded_channel();
        let (stop_tx, stop_rx) = watch::channel(false);

        let worker = thread::Builder::new()
            .name("ytm-listen".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = evt_tx.send(ListenEvent::Error(
                        "Gagal memulai runtime Listen Together.".into(),
                    ));
                    return;
                };
                rt.block_on(run_host_relay(
                    base_url,
                    room_code,
                    host_token,
                    host_name,
                    evt_tx,
                    ctrl_rx,
                    stop_rx,
                ));
            })
            .ok();

        self.evt_rx = Some(evt_rx);
        self.ctrl_tx = Some(ctrl_tx);
        self.stop_tx = Some(stop_tx);
        self.worker = worker;
        Ok(())
    }

    pub fn join_relay(
        &mut self,
        relay_url: &str,
        raw_code: &str,
        display_name: String,
    ) -> Result<(), String> {
        let base_url = normalize_relay_url(relay_url)?;
        let room_code = normalize_room_code(raw_code)?;
        let guest_name = sanitize_name(&display_name, "Pendengar");

        self.leave();

        let (evt_tx, evt_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = watch::channel(false);

        let worker = thread::Builder::new()
            .name("ytm-listen".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = evt_tx.send(ListenEvent::Error(
                        "Gagal memulai runtime Listen Together.".into(),
                    ));
                    return;
                };
                rt.block_on(run_guest_relay(
                    base_url,
                    room_code,
                    guest_name,
                    evt_tx,
                    stop_rx,
                ));
            })
            .ok();

        self.evt_rx = Some(evt_rx);
        self.ctrl_tx = None;
        self.stop_tx = Some(stop_tx);
        self.worker = worker;
        Ok(())
    }

    pub fn broadcast_sync(&self, state: ListenSyncState) {
        if let Some(ref tx) = self.ctrl_tx {
            let _ = tx.send(HostControl::BroadcastSync(state));
        }
    }

    pub fn poll_events(&self) -> Vec<ListenEvent> {
        let mut out = Vec::new();
        if let Some(ref rx) = self.evt_rx {
            while let Ok(ev) = rx.try_recv() {
                out.push(ev);
            }
        }
        out
    }

    pub fn leave(&mut self) {
        if let Some(tx) = self.ctrl_tx.take() {
            let _ = tx.send(HostControl::Stop);
        }
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(true);
        }
        self.evt_rx = None;
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ListenManager {
    fn drop(&mut self) {
        self.leave();
    }
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Detects the primary outbound IPv4 address via UDP routing lookup (no packets sent).
pub fn detect_local_ipv4() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("8.8.8.8:80").is_ok()
        && let Ok(addr) = sock.local_addr()
        && addr.is_ipv4()
        && !addr.ip().is_unspecified()
    {
        return addr.ip().to_string();
    }
    "127.0.0.1".to_string()
}

/// Generates a 6-character uppercase alphanumeric room code without ambiguous characters.
pub fn generate_room_code() -> String {
    generate_token(6)
}

fn generate_host_token() -> String {
    generate_token(16)
}

fn generate_token(len: usize) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5A5A_1234_5678_9ABC);
    let mut seed =
        nanos ^ (u64::from(std::process::id()) << 32) ^ ((len as u64) << 16) ^ 0x9E37_79B9_7F4A_7C15;
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let idx = (z as usize) % CODE_ALPHABET.len();
        out.push(CODE_ALPHABET[idx] as char);
    }
    out
}

/// Validates and normalizes an HTTPS/HTTP Cloudflare Workers relay base URL.
pub fn normalize_relay_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Isi URL Relay Cloudflare Workers terlebih dahulu.".into());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL Relay tidak boleh mengandung spasi atau karakter kontrol.".into());
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return Err("URL Relay harus dimulai dengan https:// atau http://.".into());
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err("URL Relay tidak valid.".into());
    }
    Ok(trimmed.to_string())
}

/// Validates and normalizes an online room code (4..=16 uppercase ASCII alphanumeric).
pub fn normalize_room_code(raw: &str) -> Result<String, String> {
    let code = raw.trim().trim_start_matches('#').to_ascii_uppercase();
    if !(4..=16).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("Kode room harus 4–16 huruf/angka (contoh: K7M9XP).".into());
    }
    Ok(code)
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Parses `host:port#CODE` or `host#CODE` (defaulting port to `38471`).
pub fn parse_invite(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Masukkan kode undangan (contoh: 192.168.1.5:38471#AB12CD).".into());
    }
    let Some((host_part, code_part)) = trimmed.split_once('#') else {
        return Err("Format undangan harus IP:PORT#KODE atau IP#KODE.".into());
    };
    let host_part = host_part.trim();
    let code = code_part.trim().to_ascii_uppercase();
    if host_part.is_empty() {
        return Err("Alamat host tidak boleh kosong.".into());
    }
    if code.is_empty() || code.len() > 16 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("Kode room tidak valid.".into());
    }

    let addr = if let Some((h, p)) = host_part.rsplit_once(':') {
        if h.is_empty() {
            return Err("Alamat host tidak boleh kosong.".into());
        }
        let port: u16 = p
            .trim()
            .parse()
            .map_err(|_| "Port pada undangan tidak valid.".to_string())?;
        if port == 0 {
            return Err("Port harus antara 1 sampai 65535.".into());
        }
        format!("{}:{port}", h.trim())
    } else {
        format!("{host_part}:{DEFAULT_LISTEN_PORT}")
    };

    Ok((addr, code))
}

fn sanitize_name(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(32)
        .collect();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean
    }
}

fn sync_to_json_value(state: &ListenSyncState) -> serde_json::Value {
    serde_json::json!({
        "video_id": state.video_id,
        "title": state.title,
        "artist": state.artist,
        "duration_sec": state.duration_sec,
        "thumbnail_url": state.thumbnail_url,
        "position_sec": state.position_sec,
        "is_playing": state.is_playing,
        "sent_at_ms": state.sent_at_ms,
    })
}

fn sync_to_json_line(state: &ListenSyncState) -> String {
    let mut val = sync_to_json_value(state);
    val["type"] = serde_json::Value::String("sync".into());
    let mut line = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    line
}

fn members_to_json_line(members: &[String]) -> String {
    let val = serde_json::json!({
        "type": "members",
        "members": members,
    });
    let mut line = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    line
}

fn error_to_json_line(message: &str) -> String {
    let val = serde_json::json!({
        "type": "error",
        "message": message,
    });
    let mut line = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    line
}

fn parse_sync_from_value(val: &serde_json::Value) -> Option<ListenSyncState> {
    let video_id = val["video_id"].as_str()?.trim().to_string();
    if video_id.is_empty() {
        return None;
    }
    let title = val["title"].as_str().unwrap_or("").to_string();
    let artist = val["artist"].as_str().unwrap_or("").to_string();
    let duration_sec = val["duration_sec"].as_u64().unwrap_or(0) as u32;
    let thumbnail_url = val["thumbnail_url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let position_sec = val["position_sec"].as_f64().unwrap_or(0.0) as f32;
    let is_playing = val["is_playing"].as_bool().unwrap_or(false);
    let sent_at_ms = val["sent_at_ms"].as_u64().unwrap_or_else(now_epoch_ms);
    Some(ListenSyncState {
        video_id,
        title,
        artist,
        duration_sec,
        thumbnail_url,
        position_sec: if position_sec.is_finite() {
            position_sec.max(0.0)
        } else {
            0.0
        },
        is_playing,
        sent_at_ms,
    })
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buf: &mut String,
) -> Result<usize, String> {
    buf.clear();
    let mut limited = reader.take((MAX_LINE_BYTES + 1) as u64);
    let n = limited
        .read_line(buf)
        .await
        .map_err(|e| format!("Koneksi terputus: {e}"))?;
    if buf.len() > MAX_LINE_BYTES {
        return Err("Pesan melebihi batas ukuran.".into());
    }
    Ok(n)
}

struct PeerHandle {
    id: u64,
    name: String,
    tx: tmpsc::UnboundedSender<String>,
}

enum InternalHostMsg {
    PeerConnected {
        peer: PeerHandle,
    },
    PeerDisconnected {
        id: u64,
    },
}

fn build_member_list(host_name: &str, peers: &[PeerHandle]) -> Vec<String> {
    let mut out = Vec::with_capacity(peers.len() + 1);
    out.push(host_name.to_string());
    for p in peers {
        out.push(p.name.clone());
    }
    out
}

fn make_unique_name(base: &str, host_name: &str, peers: &[PeerHandle]) -> String {
    let mut candidate = base.to_string();
    let mut idx = 2u32;
    while candidate == host_name || peers.iter().any(|p| p.name == candidate) {
        candidate = format!("{base} ({idx})");
        idx += 1;
    }
    candidate
}

async fn run_host(
    port: u16,
    room_code: String,
    host_name: String,
    evt_tx: Sender<ListenEvent>,
    mut ctrl_rx: tmpsc::UnboundedReceiver<HostControl>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let bind_addr = format!("0.0.0.0:{port}");
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            let _ = evt_tx.send(ListenEvent::Error(format!(
                "Gagal membuka port {port}: {e}"
            )));
            return;
        }
    };
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let ip = detect_local_ipv4();
    let invite = format!("{ip}:{actual_port}#{room_code}");

    let _ = evt_tx.send(ListenEvent::HostStarted {
        invite,
        room_code: room_code.clone(),
        port: actual_port,
    });
    let _ = evt_tx.send(ListenEvent::MembersUpdated(vec![host_name.clone()]));

    let (internal_tx, mut internal_rx) = tmpsc::unbounded_channel::<InternalHostMsg>();
    let mut peers: Vec<PeerHandle> = Vec::new();
    let mut next_peer_id: u64 = 1;
    let mut latest_sync: Option<ListenSyncState> = None;

    loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            ctrl = ctrl_rx.recv() => {
                match ctrl {
                    Some(HostControl::BroadcastSync(sync)) => {
                        let line = sync_to_json_line(&sync);
                        latest_sync = Some(sync);
                        peers.retain(|p| p.tx.send(line.clone()).is_ok());
                    }
                    Some(HostControl::Stop) | None => break,
                }
            }
            internal = internal_rx.recv() => {
                match internal {
                    Some(InternalHostMsg::PeerConnected { mut peer }) => {
                        if peers.len() >= MAX_PEERS {
                            let _ = peer.tx.send(error_to_json_line("Room sudah penuh (maks 16)."));
                            continue;
                        }
                        peer.name = make_unique_name(&peer.name, &host_name, &peers);
                        let welcome = serde_json::json!({
                            "type": "welcome",
                            "room": room_code,
                            "host": host_name,
                            "you": peer.name,
                        });
                        let mut welcome_line = serde_json::to_string(&welcome).unwrap_or_else(|_| "{}".into());
                        welcome_line.push('\n');
                        let _ = peer.tx.send(welcome_line);
                        if let Some(ref sync) = latest_sync {
                            let _ = peer.tx.send(sync_to_json_line(sync));
                        }
                        peers.push(peer);
                        let members = build_member_list(&host_name, &peers);
                        let line = members_to_json_line(&members);
                        peers.retain(|p| p.tx.send(line.clone()).is_ok());
                        let _ = evt_tx.send(ListenEvent::MembersUpdated(members));
                    }
                    Some(InternalHostMsg::PeerDisconnected { id }) => {
                        let before = peers.len();
                        peers.retain(|p| p.id != id);
                        if peers.len() != before {
                            let members = build_member_list(&host_name, &peers);
                            let line = members_to_json_line(&members);
                            peers.retain(|p| p.tx.send(line.clone()).is_ok());
                            let _ = evt_tx.send(ListenEvent::MembersUpdated(members));
                        }
                    }
                    None => {}
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _addr)) = accepted else {
                    continue;
                };
                let peer_id = next_peer_id;
                next_peer_id = next_peer_id.wrapping_add(1);
                let expected_room = room_code.clone();
                let itx = internal_tx.clone();
                let mut peer_stop = stop_rx.clone();
                tokio::spawn(async move {
                    handle_host_peer(stream, peer_id, expected_room, itx, &mut peer_stop).await;
                });
            }
        }
    }
}

async fn handle_host_peer(
    stream: TcpStream,
    peer_id: u64,
    expected_room: String,
    internal_tx: tmpsc::UnboundedSender<InternalHostMsg>,
    stop_rx: &mut watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    // Expect `join` handshake within 5s.
    let join_res = tokio::time::timeout(CONNECT_TIMEOUT, read_bounded_line(&mut reader, &mut line)).await;
    let Ok(Ok(n)) = join_res else {
        return;
    };
    if n == 0 {
        return;
    }

    let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
        let _ = write_half
            .write_all(error_to_json_line("Pesan join tidak valid.").as_bytes())
            .await;
        return;
    };
    if val["type"].as_str() != Some("join") {
        let _ = write_half
            .write_all(error_to_json_line("Handshake join diperlukan.").as_bytes())
            .await;
        return;
    }
    let room = val["room"].as_str().unwrap_or("").trim();
    if !room.eq_ignore_ascii_case(&expected_room) {
        let _ = write_half
            .write_all(error_to_json_line("Kode room salah").as_bytes())
            .await;
        return;
    }
    let name = sanitize_name(val["name"].as_str().unwrap_or("Pendengar"), "Pendengar");

    let (out_tx, mut out_rx) = tmpsc::unbounded_channel::<String>();
    if internal_tx
        .send(InternalHostMsg::PeerConnected {
            peer: PeerHandle {
                id: peer_id,
                name,
                tx: out_tx,
            },
        })
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            msg = out_rx.recv() => {
                match msg {
                    Some(text) => {
                        if write_half.write_all(text.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            read = read_bounded_line(&mut reader, &mut line) => {
                match read {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        // Guests are read-only observers; ignore unknown client messages.
                    }
                }
            }
        }
    }

    let _ = internal_tx.send(InternalHostMsg::PeerDisconnected { id: peer_id });
}

async fn run_guest(
    addr: String,
    room_code: String,
    invite: String,
    guest_name: String,
    evt_tx: Sender<ListenEvent>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let connect_res = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr)).await;
    let stream = match connect_res {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let _ = evt_tx.send(ListenEvent::Disconnected(format!(
                "Tidak bisa terhubung ke {addr}: {e}"
            )));
            return;
        }
        Err(_) => {
            let _ = evt_tx.send(ListenEvent::Disconnected(format!(
                "Koneksi ke {addr} timeout."
            )));
            return;
        }
    };
    let _ = stream.set_nodelay(true);

    let (read_half, mut write_half) = stream.into_split();
    let join_msg = serde_json::json!({
        "type": "join",
        "room": room_code,
        "name": guest_name,
    });
    let mut join_line = serde_json::to_string(&join_msg).unwrap_or_else(|_| "{}".into());
    join_line.push('\n');
    if let Err(e) = write_half.write_all(join_line.as_bytes()).await {
        let _ = evt_tx.send(ListenEvent::Disconnected(format!(
            "Gagal mengirim join: {e}"
        )));
        return;
    }

    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let mut welcomed = false;

    loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            read = read_bounded_line(&mut reader, &mut line) => {
                let n = match read {
                    Ok(n) => n,
                    Err(e) => {
                        let _ = evt_tx.send(ListenEvent::Disconnected(e));
                        break;
                    }
                };
                if n == 0 {
                    let _ = evt_tx.send(ListenEvent::Disconnected("Host menutup room.".into()));
                    break;
                }
                let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                match val["type"].as_str().unwrap_or("") {
                    "welcome" => {
                        if !welcomed {
                            welcomed = true;
                            let _ = evt_tx.send(ListenEvent::Joined {
                                invite: invite.clone(),
                                room_code: room_code.clone(),
                            });
                        }
                    }
                    "members" => {
                        if let Some(arr) = val["members"].as_array() {
                            let names = arr
                                .iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect();
                            let _ = evt_tx.send(ListenEvent::MembersUpdated(names));
                        }
                    }
                    "sync" => {
                        if let Some(sync) = parse_sync_from_value(&val) {
                            let _ = evt_tx.send(ListenEvent::SyncReceived(sync));
                        }
                    }
                    "error" => {
                        let msg = val["message"]
                            .as_str()
                            .unwrap_or("Ditolak oleh host.")
                            .to_string();
                        let _ = evt_tx.send(ListenEvent::Error(msg.clone()));
                        let _ = evt_tx.send(ListenEvent::Disconnected(msg));
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
}

fn build_relay_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent("YTM-rust/0.1")
        .build()
        .map_err(|e| format!("Gagal membuat HTTP client relay: {e}"))
}

async fn post_relay_json(
    http: &reqwest::Client,
    url: &str,
    payload: &serde_json::Value,
    timeout: Duration,
) -> Result<(reqwest::StatusCode, serde_json::Value), String> {
    let body = serde_json::to_vec(payload)
        .map_err(|e| format!("Gagal serialisasi JSON relay: {e}"))?;
    let resp = http
        .post(url)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Gagal menghubungi relay: {e}"))?;
    let status = resp.status();
    let raw = resp
        .bytes()
        .await
        .map_err(|e| format!("Gagal membaca respons relay: {e}"))?;
    let json = serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null);
    Ok((status, json))
}

fn parse_members_json(val: &serde_json::Value) -> Vec<String> {
    val["members"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

async fn run_host_relay(
    base_url: String,
    room_code: String,
    host_token: String,
    host_name: String,
    evt_tx: Sender<ListenEvent>,
    mut ctrl_rx: tmpsc::UnboundedReceiver<HostControl>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let http = match build_relay_client(RELAY_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            let _ = evt_tx.send(ListenEvent::Error(e));
            return;
        }
    };

    let host_url = format!("{base_url}/room/{room_code}/host");
    let leave_url = format!("{base_url}/room/{room_code}/leave");

    let init_payload = serde_json::json!({
        "host_token": host_token,
        "host_name": host_name,
        "sync": serde_json::Value::Null,
    });
    match post_relay_json(&http, &host_url, &init_payload, RELAY_TIMEOUT).await {
        Ok((status, json)) if status.is_success() => {
            let members = parse_members_json(&json);
            let _ = evt_tx.send(ListenEvent::HostStarted {
                invite: room_code.clone(),
                room_code: room_code.clone(),
                port: 0,
            });
            let _ = evt_tx.send(ListenEvent::MembersUpdated(if members.is_empty() {
                vec![host_name.clone()]
            } else {
                members
            }));
        }
        Ok((status, json)) => {
            let msg = json["error"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("Relay mengembalikan HTTP {status}"));
            let _ = evt_tx.send(ListenEvent::Error(msg.clone()));
            let _ = evt_tx.send(ListenEvent::Disconnected(msg));
            return;
        }
        Err(e) => {
            let _ = evt_tx.send(ListenEvent::Error(e.clone()));
            let _ = evt_tx.send(ListenEvent::Disconnected(e));
            return;
        }
    }

    let mut latest_sync: Option<ListenSyncState> = None;
    let mut last_members = vec![host_name.clone()];
    let mut heartbeat = tokio::time::interval(RELAY_HOST_HEARTBEAT);
    heartbeat.tick().await;

    loop {
        let mut send_now = false;
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            ctrl = ctrl_rx.recv() => {
                match ctrl {
                    Some(HostControl::BroadcastSync(sync)) => {
                        latest_sync = Some(sync);
                        send_now = true;
                    }
                    Some(HostControl::Stop) | None => break,
                }
            }
            _ = heartbeat.tick() => {
                send_now = true;
            }
        }

        if send_now {
            let sync_val = latest_sync
                .as_ref()
                .map(sync_to_json_value)
                .unwrap_or(serde_json::Value::Null);
            let payload = serde_json::json!({
                "host_token": host_token,
                "host_name": host_name,
                "sync": sync_val,
            });
            if let Ok((status, json)) =
                post_relay_json(&http, &host_url, &payload, RELAY_TIMEOUT).await
            {
                if status.is_success() {
                    let members = parse_members_json(&json);
                    if !members.is_empty() && members != last_members {
                        last_members = members.clone();
                        let _ = evt_tx.send(ListenEvent::MembersUpdated(members));
                    }
                } else if status.as_u16() == 403 {
                    let msg = json["error"]
                        .as_str()
                        .unwrap_or("Token host ditolak relay.")
                        .to_string();
                    let _ = evt_tx.send(ListenEvent::Error(msg.clone()));
                    let _ = evt_tx.send(ListenEvent::Disconnected(msg));
                    return;
                }
            }
        }
    }

    let leave_payload = serde_json::json!({
        "host_token": host_token,
    });
    let _ = post_relay_json(&http, &leave_url, &leave_payload, RELAY_LEAVE_TIMEOUT).await;
}

async fn run_guest_relay(
    base_url: String,
    room_code: String,
    guest_name: String,
    evt_tx: Sender<ListenEvent>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let http = match build_relay_client(RELAY_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            let _ = evt_tx.send(ListenEvent::Error(e));
            return;
        }
    };

    let join_url = format!("{base_url}/room/{room_code}/join");
    let leave_url = format!("{base_url}/room/{room_code}/leave");
    let join_payload = serde_json::json!({ "name": guest_name });

    let assigned_name = match post_relay_json(&http, &join_url, &join_payload, RELAY_TIMEOUT).await
    {
        Ok((status, json)) if status.is_success() => {
            let assigned = json["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&guest_name)
                .to_string();
            let _ = evt_tx.send(ListenEvent::Joined {
                invite: room_code.clone(),
                room_code: room_code.clone(),
            });
            let members = parse_members_json(&json);
            if !members.is_empty() {
                let _ = evt_tx.send(ListenEvent::MembersUpdated(members));
            }
            if let Some(sync) = json.get("sync").and_then(parse_sync_from_value) {
                let _ = evt_tx.send(ListenEvent::SyncReceived(sync));
            }
            assigned
        }
        Ok((status, json)) => {
            let msg = json["error"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("Gagal gabung room (HTTP {status})"));
            let _ = evt_tx.send(ListenEvent::Error(msg.clone()));
            let _ = evt_tx.send(ListenEvent::Disconnected(msg));
            return;
        }
        Err(e) => {
            let _ = evt_tx.send(ListenEvent::Error(e.clone()));
            let _ = evt_tx.send(ListenEvent::Disconnected(e));
            return;
        }
    };

    let state_url = format!(
        "{base_url}/room/{room_code}/state?name={}",
        percent_encode_query(&assigned_name)
    );
    let mut last_members: Vec<String> = Vec::new();
    let mut poll = tokio::time::interval(RELAY_GUEST_POLL);
    poll.tick().await;

    loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            _ = poll.tick() => {
                match http.get(&state_url).timeout(RELAY_TIMEOUT).send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        if status.as_u16() == 404 {
                            let _ = evt_tx.send(ListenEvent::Disconnected(
                                "Host menutup room.".into(),
                            ));
                            return;
                        }
                        if status.is_success()
                            && let Ok(raw) = resp.bytes().await
                            && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&raw)
                        {
                            let members = parse_members_json(&json);
                            if !members.is_empty() && members != last_members {
                                last_members = members.clone();
                                let _ = evt_tx.send(ListenEvent::MembersUpdated(members));
                            }
                            if let Some(sync) = json.get("sync").and_then(parse_sync_from_value) {
                                let _ = evt_tx.send(ListenEvent::SyncReceived(sync));
                            }
                        }
                    }
                    Err(_) => {
                        // Transient poll error; retry on next tick.
                    }
                }
            }
        }
    }

    let leave_payload = serde_json::json!({ "name": assigned_name });
    let _ = post_relay_json(&http, &leave_url, &leave_payload, RELAY_LEAVE_TIMEOUT).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_relay_url_and_room_code_validate_inputs() {
        assert_eq!(
            normalize_relay_url(" https://ytm-rust-relay.user.workers.dev/ ").unwrap(),
            "https://ytm-rust-relay.user.workers.dev"
        );
        assert_eq!(
            normalize_relay_url("http://127.0.0.1:8787///").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert!(normalize_relay_url("").is_err());
        assert!(normalize_relay_url("ftp://example.com").is_err());
        assert!(normalize_relay_url("https://bad host.com").is_err());

        assert_eq!(normalize_room_code(" #k7m9xp ").unwrap(), "K7M9XP");
        assert_eq!(normalize_room_code("abcd1234").unwrap(), "ABCD1234");
        assert!(normalize_room_code("ab").is_err());
        assert!(normalize_room_code("BAD-CODE").is_err());
    }

    #[test]
    fn parse_invite_accepts_valid_and_rejects_invalid() {
        let (addr, code) = parse_invite(" 192.168.1.10:38471#ab12cd ").expect("valid");
        assert_eq!(addr, "192.168.1.10:38471");
        assert_eq!(code, "AB12CD");

        let (addr_def, code_def) = parse_invite("100.64.0.1#xyz9").expect("default port");
        assert_eq!(addr_def, format!("100.64.0.1:{DEFAULT_LISTEN_PORT}"));
        assert_eq!(code_def, "XYZ9");

        assert!(parse_invite("").is_err());
        assert!(parse_invite("192.168.1.10:38471").is_err());
        assert!(parse_invite(":38471#AB12").is_err());
        assert!(parse_invite("192.168.1.10:abc#AB12").is_err());
        assert!(parse_invite("192.168.1.10:0#AB12").is_err());
        assert!(parse_invite("192.168.1.10#bad-code!").is_err());
    }

    #[test]
    fn loopback_host_guest_sync_round_trip() {
        let mut host = ListenManager::new();
        host.start_host(0, "HostUser".into());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut room_code = String::new();
        let mut port = 0u16;
        while std::time::Instant::now() < deadline && port == 0 {
            for ev in host.poll_events() {
                if let ListenEvent::HostStarted {
                    room_code: rc,
                    port: p,
                    ..
                } = ev
                {
                    room_code = rc;
                    port = p;
                }
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(port > 0 && room_code.len() == 6);

        let mut guest = ListenManager::new();
        guest
            .join(&format!("127.0.0.1:{port}#{room_code}"), "GuestUser".into())
            .expect("join call");

        let mut joined = false;
        let mut guest_members = Vec::new();
        while std::time::Instant::now() < deadline && !joined {
            for ev in guest.poll_events() {
                match ev {
                    ListenEvent::Joined { .. } => joined = true,
                    ListenEvent::MembersUpdated(m) => guest_members = m,
                    _ => {}
                }
            }
            let _ = host.poll_events();
            thread::sleep(Duration::from_millis(15));
        }
        assert!(joined);

        let expected = ListenSyncState {
            video_id: "pgXpM4l_MwI".into(),
            title: "Show".into(),
            artist: "Ado".into(),
            duration_sec: 189,
            thumbnail_url: Some("https://example.com/t.jpg".into()),
            position_sec: 42.5,
            is_playing: true,
            sent_at_ms: now_epoch_ms(),
        };
        host.broadcast_sync(expected.clone());

        let mut received = None;
        let sync_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < sync_deadline && received.is_none() {
            for ev in guest.poll_events() {
                match ev {
                    ListenEvent::SyncReceived(s) => received = Some(s),
                    ListenEvent::MembersUpdated(m) => guest_members = m,
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(received, Some(expected));
        assert!(guest_members.contains(&"HostUser".to_string()));
        assert!(guest_members.contains(&"GuestUser".to_string()));

        guest.leave();
        host.leave();
    }
}
