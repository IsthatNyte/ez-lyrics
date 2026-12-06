use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LetterTiming {
    #[serde(rename = "Text")]
    pub text: String,
    #[serde(rename = "StartTime")]
    pub start_time: f64,
    #[serde(rename = "EndTime")]
    pub end_time: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Syllable {
    #[serde(rename = "Text")]
    pub text: String,
    #[serde(rename = "StartTime")]
    pub start_time: f64,
    #[serde(rename = "EndTime")]
    pub end_time: f64,
    #[serde(rename = "IsPartOfWord")]
    pub is_part_of_word: bool,
    #[serde(rename = "Letters", skip_serializing_if = "Option::is_none")]
    pub letters: Option<Vec<LetterTiming>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LyricLine {
    pub time: f64,
    #[serde(rename = "endTime")]
    pub end_time: f64,
    pub text: String,
    #[serde(rename = "OppositeAligned")]
    pub opposite_aligned: bool,
    #[serde(rename = "Syllables")]
    pub syllables: Vec<Syllable>,
    #[serde(rename = "Background")]
    pub background: Vec<Syllable>,
    #[serde(rename = "isInterlude", skip_serializing_if = "Option::is_none")]
    pub is_interlude: Option<bool>,
    #[serde(rename = "isStatic", skip_serializing_if = "Option::is_none")]
    pub is_static: Option<bool>,
    #[serde(rename = "lyricType", skip_serializing_if = "Option::is_none")]
    pub lyric_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rom: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trans: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentSong {
    pub title: String,
    pub artist: String,
    pub cover: String,
    pub uri: String,
}

#[derive(Clone, Debug)]
pub struct AppState {
    pub version: u64,
    pub current_track: String,
    pub current_artist: String,
    pub current_album: String,
    pub current_track_id: String,
    pub album_cover: String,
    pub dominant_color: String,
    pub lyrics: Vec<LyricLine>,
    pub base_pos: f64,
    pub duration: f64,
    pub is_playing: bool,
    pub audio_peak: f64,
    pub fft_bands: [f64; 8],
    pub is_loop: bool,
    pub is_shuffle: bool,
    pub audio_norm: bool,
    pub click_through: bool,
    pub discord_rpc: bool,
    pub discord_connected: bool,
    pub bpm: u32,
    pub musical_key: String,
    pub recent_songs: Vec<RecentSong>,
    pub current_mode: String,
    pub saved_rect: Option<(i32, i32, i32, i32)>,
    pub lyrics_cache: HashMap<String, Vec<LyricLine>>,
    pub cover_cache: HashMap<String, (String, String)>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: 1,
            current_track: "Waiting for Spotify...".to_string(),
            current_artist: "Play a song to begin".to_string(),
            current_album: String::new(),
            current_track_id: String::new(),
            album_cover: String::new(),
            dominant_color: "#ffffff".to_string(),
            lyrics: Vec::new(),
            base_pos: 0.0,
            duration: 180.0,
            is_playing: false,
            audio_peak: 0.0,
            fft_bands: [0.06; 8],
            is_loop: false,
            is_shuffle: false,
            audio_norm: true,
            click_through: false,
            discord_rpc: false,
            discord_connected: false,
            bpm: 0,
            musical_key: String::new(),
            recent_songs: Vec::new(),
            current_mode: "expanded".to_string(),
            saved_rect: None,
            lyrics_cache: HashMap::new(),
            cover_cache: HashMap::new(),
        }
    }
}

pub type SharedState = Arc<Mutex<AppState>>;

pub fn config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ez_lyrics_config.json")
}

pub fn load_user_config() -> Value {
    let p = config_path();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if v.is_object() {
                return v;
            }
        }
    }
    json!({
        "spicy_api_key": "",
        "saved_playlist_tracks": {},
        "ui_state": {}
    })
}

pub fn save_user_config(cfg: &Value) {
    let p = config_path();
    if let Ok(text) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(p, text);
    }
}
