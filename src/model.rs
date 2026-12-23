//! Shared UI & Core domain models and Command/Event channel contracts.
//!
//! Fase 2-6 workers build against these types without colliding on UI files.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Home,
    Explore,
    Genre,
    Library,
    Search,
    Playlist,
    NowPlaying,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NowPlayingTab {
    UpNext,
    #[default]
    Lyrics,
    Related,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchFilter {
    #[default]
    All,
    Songs,
    Albums,
    Artists,
    Playlists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioQuality {
    Low,
    #[default]
    Normal,
    High,
}

impl AudioQuality {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Rendah • Opus 50k",
            Self::Normal => "Normal • Opus 131k",
            Self::High => "Tinggi • Best",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Low => "OPUS 50k",
            Self::Normal => "OPUS 131k",
            Self::High => "HQ AUDIO",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: u32,
    pub plays_label: String,
    pub accent_rgb: [u8; 3],
    pub accent_rgb_2: [u8; 3],
    pub thumbnail_url: Option<String>,
}

impl Track {
    pub fn duration_text(&self) -> String {
        format_time(self.duration_sec)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixCard {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub accent_rgb: [u8; 3],
    pub accent_rgb_2: [u8; 3],
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub track_count: usize,
    pub duration_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreChip {
    pub id: String,
    pub name: String,
    pub accent_rgb: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreSection {
    pub title: String,
    pub subgenre_id: Option<String>,
    pub playlists: Vec<MixCard>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    pub time_sec: Option<f32>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct PlayerState {
    pub current_track: Option<Track>,
    pub is_playing: bool,
    pub position_sec: f32,
    pub volume: f32,
    pub queue: Vec<Track>,
    pub priority_queue_count: usize,
    pub lyrics: Vec<LyricLine>,
    pub lyrics_synced: bool,
    pub active_lyric_idx: usize,
    pub last_scrolled_lyric_idx: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub audio_quality: AudioQuality,
    pub discord_rpc: bool,
    pub close_to_tray: bool,
    pub resume_last_track: bool,
    pub normalize_volume: bool,
    pub auto_mix: bool,
    pub show_metrics: bool,
    pub cache_used_mb: f32,
    pub cache_limit_mb: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            audio_quality: AudioQuality::Normal,
            discord_rpc: true,
            close_to_tray: true,
            resume_last_track: true,
            normalize_volume: false,
            auto_mix: true,
            show_metrics: true,
            cache_used_mb: 18.4,
            cache_limit_mb: 50.0,
        }
    }
}

/// Commands sent from UI thread -> Core thread (implemented in Fase 2-6).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum CoreCommand {
    LoadHome,
    Search { query: String, filter: SearchFilter },
    LoadPlaylist(String),
    PlayTrack(String),
    Seek(f32),
    SetVolume(f32),
    SetQuality(AudioQuality),
    ClearCache,
}

/// Events sent from Core thread -> UI thread (implemented in Fase 2-6).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum CoreEvent {
    HomeLoaded {
        quick_picks: Vec<Track>,
        mixes: Vec<MixCard>,
    },
    SearchLoaded {
        query: String,
        tracks: Vec<Track>,
    },
    PlaybackPosition(f32),
    SessionBytesUpdated(u64),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListenMode {
    #[default]
    Online,
    Lan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListenRole {
    #[default]
    Off,
    Host,
    Guest,
}

#[derive(Debug, Clone)]
pub struct ListenUiState {
    pub mode: ListenMode,
    pub role: ListenRole,
    pub relay_url: String,
    pub room_code: String,
    pub invite_text: String,
    pub join_input: String,
    pub port: u16,
    pub members: Vec<String>,
    pub status_msg: Option<String>,
}

impl Default for ListenUiState {
    fn default() -> Self {
        Self {
            mode: ListenMode::Online,
            role: ListenRole::Off,
            relay_url: String::new(),
            room_code: String::new(),
            invite_text: String::new(),
            join_input: String::new(),
            port: 38471,
            members: Vec::new(),
            status_msg: None,
        }
    }
}

/// High-level user intents produced by UI interactions and dispatched by `main.rs`.
#[derive(Debug, Clone)]
pub enum UiAction {
    LoadHome,
    LoadExplore,
    LoadGenre { id: String, name: String },
    StartRadio(String),
    Search { query: String, filter: SearchFilter },
    LoadPlaylist(String),
    LoadLibrary,
    PlayTrack(Track),
    PlayNext(Track),
    AddToQueue(Track),
    RemoveFromQueue(usize),
    TogglePlayPause,
    NextTrack,
    PrevTrack,
    Seek(f32),
    SetVolume(f32),
    SetQuality(AudioQuality),
    SetDiscordRpc(bool),
    ListenRelayUrlChanged(String),
    ListenRelayHostStart,
    ListenRelayJoin(String),
    ListenHostStart,
    ListenJoin(String),
    ListenLeave,
    ClearCache,
    SaveCookie(String),
    Logout,
    RequestThumb { url: String, large: bool },
    SettingsChanged,
    CloseWindow,
}

pub struct AppState {
    pub screen: Screen,
    pub prev_screen: Screen,
    pub selected_mood: usize,
    pub moods: Vec<&'static str>,
    pub search_query: String,
    pub search_filter: SearchFilter,
    pub now_playing_tab: NowPlayingTab,
    pub active_playlist_idx: usize,
    pub active_playlist_title: String,
    pub active_playlist_subtitle: String,
    pub active_playlist_cover: Option<String>,
    pub playlists: Vec<PlaylistSummary>,
    pub quick_picks: Vec<Track>,
    pub mixes: Vec<MixCard>,
    pub explore_new_releases: Vec<MixCard>,
    pub explore_trending: Vec<Track>,
    pub explore_genres: Vec<GenreChip>,
    pub explore_loaded: bool,
    pub active_genre_name: String,
    pub genre_sections: Vec<GenreSection>,
    pub home_is_personalized: bool,
    pub playlist_tracks: Vec<Track>,
    pub liked_tracks: Vec<Track>,
    pub related_tracks: Vec<Track>,
    pub search_results: Vec<Track>,
    pub search_playlists: Vec<MixCard>,
    pub player: PlayerState,
    pub settings: AppSettings,
    pub listen: ListenUiState,
    pub session_bytes: u64,
    pub ram_mb_display: f32,
    pub account_name: String,
    pub account_email: String,
    pub is_authenticated: bool,
    pub cookie_input: String,
    pub is_loading: bool,
    pub status_banner: Option<(String, bool)>,
    pub cjk_font_loaded: bool,
}

impl AppState {
    pub fn empty() -> Self {
        Self {
            screen: Screen::Home,
            prev_screen: Screen::Home,
            selected_mood: 0,
            moods: vec![
                "Semua", "Santai", "Energi", "Fokus", "Senang", "Romansa", "Tidur",
            ],
            search_query: String::new(),
            search_filter: SearchFilter::All,
            now_playing_tab: NowPlayingTab::Lyrics,
            active_playlist_idx: 0,
            active_playlist_title: String::new(),
            active_playlist_subtitle: String::new(),
            active_playlist_cover: None,
            playlists: Vec::new(),
            quick_picks: Vec::new(),
            mixes: Vec::new(),
            explore_new_releases: Vec::new(),
            explore_trending: Vec::new(),
            explore_genres: Vec::new(),
            explore_loaded: false,
            active_genre_name: String::new(),
            genre_sections: Vec::new(),
            home_is_personalized: false,
            playlist_tracks: Vec::new(),
            liked_tracks: Vec::new(),
            related_tracks: Vec::new(),
            search_results: Vec::new(),
            search_playlists: Vec::new(),
            player: PlayerState {
                current_track: None,
                is_playing: false,
                position_sec: 0.0,
                volume: 0.72,
                queue: Vec::new(),
                priority_queue_count: 0,
                lyrics: Vec::new(),
                lyrics_synced: false,
                active_lyric_idx: 0,
                last_scrolled_lyric_idx: None,
            },
            settings: AppSettings::default(),
            listen: ListenUiState::default(),
            session_bytes: 0,
            ram_mb_display: 0.0,
            account_name: "Mode Tamu".into(),
            account_email: "Belum masuk".into(),
            is_authenticated: false,
            cookie_input: String::new(),
            is_loading: false,
            status_banner: None,
            cjk_font_loaded: false,
        }
    }

    #[cfg(test)]
    pub fn dummy() -> Self {
        let quick_picks = vec![
            Track {
                id: "pgXpM4l_MwI".into(),
                title: "Show".into(),
                artist: "Ado".into(),
                album: "Zanmu".into(),
                duration_sec: 189,
                plays_label: "184 jt diputar".into(),
                accent_rgb: [0xE1, 0x1D, 0x48],
                accent_rgb_2: [0x4C, 0x1D, 0x95],
                thumbnail_url: None,
            },
            Track {
                id: "F64yFFnZfkI".into(),
                title: "Itte".into(),
                artist: "Yorushika".into(),
                album: "Natsukusa ga Jama wo Suru".into(),
                duration_sec: 242,
                plays_label: "196 jt diputar".into(),
                accent_rgb: [0x0E, 0xA5, 0xE9],
                accent_rgb_2: [0x1E, 0x3A, 0x8A],
                thumbnail_url: None,
            },
            Track {
                id: "4NRXx6U8ABQ".into(),
                title: "Blinding Lights".into(),
                artist: "The Weeknd".into(),
                album: "After Hours".into(),
                duration_sec: 200,
                plays_label: "4,2 M diputar".into(),
                accent_rgb: [0xF5, 0x9E, 0x0B],
                accent_rgb_2: [0x99, 0x1B, 0x1B],
                thumbnail_url: None,
            },
            Track {
                id: "g5xxhaKm1IA".into(),
                title: "Malibu Nights".into(),
                artist: "LANY".into(),
                album: "Malibu Nights".into(),
                duration_sec: 286,
                plays_label: "92 jt diputar".into(),
                accent_rgb: [0x10, 0xB9, 0x81],
                accent_rgb_2: [0x0F, 0x17, 0x2A],
                thumbnail_url: None,
            },
        ];

        let mixes = vec![
            MixCard {
                id: "mix-super".into(),
                title: "My Supermix".into(),
                subtitle: "Ado, Yorushika, YOASOBI, LANY".into(),
                accent_rgb: [0xBE, 0x12, 0x3C],
                accent_rgb_2: [0x1E, 0x1B, 0x4B],
                thumbnail_url: None,
            },
            MixCard {
                id: "mix-1".into(),
                title: "Mix Lagu 1".into(),
                subtitle: "suis from Yorushika, Eve, Kenshi".into(),
                accent_rgb: [0x02, 0x84, 0xC7],
                accent_rgb_2: [0x11, 0x18, 0x27],
                thumbnail_url: None,
            },
            MixCard {
                id: "mix-2".into(),
                title: "Mix Lagu 2".into(),
                subtitle: "The Weeknd, Joji, Cigarettes After Sex".into(),
                accent_rgb: [0xD9, 0x77, 0x06],
                accent_rgb_2: [0x45, 0x0A, 0x0A],
                thumbnail_url: None,
            },
            MixCard {
                id: "mix-replay".into(),
                title: "Dengar Lagi".into(),
                subtitle: "Maisie Peters, NIKI, Lauv".into(),
                accent_rgb: [0x05, 0x96, 0x69],
                accent_rgb_2: [0x06, 0x4E, 0x3B],
                thumbnail_url: None,
            },
        ];

        let current = Track {
            id: "interviewer-ado".into(),
            title: "Interviewer".into(),
            artist: "Ado".into(),
            album: "Utattemita Album".into(),
            duration_sec: 238,
            plays_label: "3,7 jt diputar".into(),
            accent_rgb: [0xE1, 0x1D, 0x48],
            accent_rgb_2: [0x4C, 0x1D, 0x95],
            thumbnail_url: None,
        };

        let playlist_tracks = vec![
            Track {
                id: "flat-earther".into(),
                title: "Flat Earther".into(),
                artist: "Maisie Peters".into(),
                album: "Single".into(),
                duration_sec: 198,
                plays_label: "68 rb diputar".into(),
                accent_rgb: [0x1D, 0x4E, 0xD8],
                accent_rgb_2: [0x1E, 0x1B, 0x4B],
                thumbnail_url: None,
            },
            current.clone(),
            Track {
                id: "around-the-stars".into(),
                title: "Around The Stars".into(),
                artist: "suis from Yorushika".into(),
                album: "Single".into(),
                duration_sec: 264,
                plays_label: "5,5 jt diputar".into(),
                accent_rgb: [0x02, 0x84, 0xC7],
                accent_rgb_2: [0x0F, 0x17, 0x2A],
                thumbnail_url: None,
            },
            Track {
                id: "stuck-lany".into(),
                title: "Stuck".into(),
                artist: "LANY".into(),
                album: "a beautiful blur".into(),
                duration_sec: 222,
                plays_label: "2 jt diputar".into(),
                accent_rgb: [0xD9, 0x77, 0x06],
                accent_rgb_2: [0x78, 0x35, 0x0F],
                thumbnail_url: None,
            },
            Track {
                id: "hong-kong".into(),
                title: "Hong Kong".into(),
                artist: "The Weeknd".into(),
                album: "Live Session".into(),
                duration_sec: 251,
                plays_label: "72 jt diputar".into(),
                accent_rgb: [0x05, 0x96, 0x69],
                accent_rgb_2: [0x06, 0x4E, 0x3B],
                thumbnail_url: None,
            },
        ];

        let search_results = vec![
            quick_picks[0].clone(),
            Track {
                id: "usseewa".into(),
                title: "Usseewa".into(),
                artist: "Ado".into(),
                album: "Kyogen".into(),
                duration_sec: 206,
                plays_label: "312 jt diputar".into(),
                accent_rgb: [0x25, 0x63, 0xEB],
                accent_rgb_2: [0x1E, 0x1B, 0x4B],
                thumbnail_url: None,
            },
            Track {
                id: "new-genesis".into(),
                title: "New Genesis".into(),
                artist: "Ado".into(),
                album: "Uta's Songs: One Piece Film Red".into(),
                duration_sec: 226,
                plays_label: "198 jt diputar".into(),
                accent_rgb: [0x7C, 0x3A, 0xED],
                accent_rgb_2: [0x3B, 0x07, 0x64],
                thumbnail_url: None,
            },
            Track {
                id: "odo".into(),
                title: "Odo".into(),
                artist: "Ado".into(),
                album: "Kyogen".into(),
                duration_sec: 210,
                plays_label: "210 jt diputar".into(),
                accent_rgb: [0xDB, 0x27, 0x77],
                accent_rgb_2: [0x50, 0x07, 0x24],
                thumbnail_url: None,
            },
            Track {
                id: "kura-kura".into(),
                title: "Kura Kura".into(),
                artist: "Ado".into(),
                album: "Zanmu".into(),
                duration_sec: 192,
                plays_label: "89 jt diputar".into(),
                accent_rgb: [0x0D, 0x94, 0x88],
                accent_rgb_2: [0x13, 0x4E, 0x4A],
                thumbnail_url: None,
            },
        ];

        let playlists = vec![
            PlaylistSummary {
                id: "LM".into(),
                title: "Musik yang Disukai".into(),
                subtitle: "Playlist otomatis • 142 lagu".into(),
                track_count: 142,
                duration_label: "8 jam 14 mnt".into(),
            },
            PlaylistSummary {
                id: "PL-wajib".into(),
                title: "Wajib hapal :v".into(),
                subtitle: "Anandiaz • 24 lagu".into(),
                track_count: 24,
                duration_label: "1 jam 32 mnt".into(),
            },
            PlaylistSummary {
                id: "PL-jpop".into(),
                title: "J-Pop & Ado Mix".into(),
                subtitle: "Playlist • 38 lagu".into(),
                track_count: 38,
                duration_label: "2 jam 21 mnt".into(),
            },
            PlaylistSummary {
                id: "PL-coding".into(),
                title: "Chill Coding".into(),
                subtitle: "Playlist • 51 lagu".into(),
                track_count: 51,
                duration_label: "3 jam 05 mnt".into(),
            },
        ];

        let lyrics: Vec<LyricLine> = [
            "Kimi no koe ga kikoeta ki ga shita",
            "Yoru no kaze ni magirete kieru",
            "Doushite namida ga afureru no darou",
            "Kotae no nai toi wo kurikaeshite",
            "Mata ashita mo onaji sora wo miru",
            "Chiisana negai wo mune ni shimatte",
            "Sotto me wo tojite aruki dasu yo",
        ]
        .into_iter()
        .map(|s| LyricLine {
            time_sec: None,
            text: s.into(),
        })
        .collect();

        Self {
            screen: Screen::Home,
            prev_screen: Screen::Home,
            selected_mood: 0,
            moods: vec![
                "Semua", "Santai", "Energi", "Fokus", "Senang", "Romansa", "Tidur",
            ],
            search_query: String::new(),
            search_filter: SearchFilter::All,
            now_playing_tab: NowPlayingTab::Lyrics,
            active_playlist_idx: 1,
            active_playlist_title: "Wajib hapal :v".into(),
            active_playlist_subtitle: "Anandiaz • 24 lagu • 1 jam 32 mnt".into(),
            active_playlist_cover: None,
            playlists,
            quick_picks,
            mixes,
            explore_new_releases: Vec::new(),
            explore_trending: Vec::new(),
            explore_genres: Vec::new(),
            explore_loaded: false,
            active_genre_name: String::new(),
            genre_sections: Vec::new(),
            home_is_personalized: false,
            playlist_tracks: playlist_tracks.clone(),
            liked_tracks: Vec::new(),
            related_tracks: Vec::new(),
            search_results,
            search_playlists: Vec::new(),
            player: PlayerState {
                current_track: Some(current),
                is_playing: false,
                position_sec: 102.0,
                volume: 0.72,
                queue: playlist_tracks,
                priority_queue_count: 0,
                lyrics,
                lyrics_synced: false,
                active_lyric_idx: 2,
                last_scrolled_lyric_idx: None,
            },
            settings: AppSettings::default(),
            listen: ListenUiState::default(),
            session_bytes: 0,
            ram_mb_display: 0.0,
            account_name: "Mode Tamu".into(),
            account_email: "Belum masuk".into(),
            is_authenticated: false,
            cookie_input: String::new(),
            is_loading: false,
            status_banner: None,
            cjk_font_loaded: false,
        }
    }

    pub fn play_track(&mut self, track: Track) {
        self.player.current_track = Some(track);
        self.player.position_sec = 0.0;
        self.player.is_playing = true;
    }

    pub fn navigate(&mut self, next: Screen) {
        if next != self.screen {
            if self.screen != Screen::NowPlaying {
                self.prev_screen = self.screen;
            }
            self.screen = next;
        }
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.status_banner = Some((msg.into(), true));
    }

    pub fn set_info(&mut self, msg: impl Into<String>) {
        self.status_banner = Some((msg.into(), false));
    }

    pub fn clear_banner(&mut self) {
        self.status_banner = None;
    }

    /// Returns true if any currently loaded track, playlist, mix, or lyric contains CJK characters.
    pub fn has_cjk_content(&self) -> bool {
        let track_has_cjk = |t: &Track| {
            contains_cjk(&t.title) || contains_cjk(&t.artist) || contains_cjk(&t.album)
        };
        if self.player.current_track.as_ref().is_some_and(track_has_cjk) {
            return true;
        }
        if self.quick_picks.iter().any(track_has_cjk)
            || self.playlist_tracks.iter().any(track_has_cjk)
            || self.search_results.iter().any(track_has_cjk)
            || self.liked_tracks.iter().any(track_has_cjk)
            || self.related_tracks.iter().any(track_has_cjk)
            || self.player.queue.iter().any(track_has_cjk)
        {
            return true;
        }
        if self
            .mixes
            .iter()
            .chain(self.search_playlists.iter())
            .any(|m| contains_cjk(&m.title) || contains_cjk(&m.subtitle))
        {
            return true;
        }
        if self.genre_sections.iter().any(|s| {
            contains_cjk(&s.title)
                || s.playlists
                    .iter()
                    .any(|m| contains_cjk(&m.title) || contains_cjk(&m.subtitle))
        }) {
            return true;
        }
        if self
            .playlists
            .iter()
            .any(|p| contains_cjk(&p.title) || contains_cjk(&p.subtitle))
        {
            return true;
        }
        if self.player.lyrics.iter().any(|l| contains_cjk(&l.text)) {
            return true;
        }
        false
    }
}

/// Returns true if `s` contains CJK Unified Ideographs, Hiragana/Katakana, CJK punctuation, or Hangul.
pub fn contains_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| ('\u{3000}'..='\u{9FFF}').contains(&c) || ('\u{AC00}'..='\u{D7AF}').contains(&c))
}

pub fn format_time(sec: u32) -> String {
    let m = sec / 60;
    let s = sec % 60;
    format!("{m}:{s:02}")
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / KIB)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / MIB)
    } else {
        format!("{:.2} GB", bytes as f64 / GIB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_time_and_bytes() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(102), "1:42");
        assert_eq!(format_time(238), "3:58");
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(4 * 1024 * 1024), "4.00 MB");
    }

    #[test]
    fn dummy_state_navigation_and_play() {
        let mut st = AppState::dummy();
        assert_eq!(st.screen, Screen::Home);
        st.navigate(Screen::Playlist);
        assert_eq!(st.screen, Screen::Playlist);
        st.navigate(Screen::NowPlaying);
        assert_eq!(st.prev_screen, Screen::Playlist);
        let first = st.quick_picks[0].clone();
        st.play_track(first.clone());
        assert_eq!(
            st.player.current_track.as_ref().map(|t| t.id.as_str()),
            Some(first.id.as_str())
        );
        assert!(st.player.is_playing);
        assert!(!st.has_cjk_content());
    }

    #[test]
    fn detects_cjk_characters() {
        assert!(!contains_cjk("Ado - Show (Zanmu)"));
        assert!(contains_cjk("夜に駆ける"));
        assert!(contains_cjk("うっせぇわ"));
        assert!(contains_cjk("사랑해"));
    }
}
