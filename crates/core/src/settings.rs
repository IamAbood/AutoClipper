//! User settings, persisted to settings.toml in the config folder.

use crate::paths;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Where tools, models and jobs live. Empty = the config folder. Takes effect on restart.
    pub data_dir: String,
    pub output_dir: String,

    pub weights: Weights,
    pub transcript_keywords: Vec<Keyword>,
    pub chat_keywords: Vec<Keyword>,

    pub clip_count: usize,
    pub min_len: f64,
    pub max_len: f64,
    /// Fraction of the peak's height above baseline the score must stay above.
    pub sustain: f64,
    /// Longest dip below the sustain threshold (seconds) that doesn't end a clip.
    pub max_gap: f64,
    pub pre_roll: f64,

    /// "16:9" or "9:16".
    pub aspect: String,
    pub whisper_model: String,
    /// Speech recognition on/off. Off = no captions or transcript keywords, but no heavy work either.
    pub transcribe: bool,
    /// Use the NVIDIA GPU for speech recognition and video encoding. Off = CPU only.
    pub gpu: bool,
    /// Use YouTube's own auto-captions when a video has them (no speech recognition needed).
    pub youtube_captions: bool,
    /// Run tools at low priority and speech recognition on fewer CPU cores. Slower, but the PC stays usable.
    pub gentle: bool,
    /// "all" = transcribe the whole video, "picks" = only around the rough picks.
    pub transcribe_scope: String,
    /// "auto", "en" or "ar".
    pub language: String,

    pub caption: CaptionStyle,
    pub avatar: AvatarSettings,
    /// Channels checked for new videos while the app is open.
    pub watch: Vec<Watch>,
    /// Saved editing styles (layout, captions, character, music…).
    pub presets: Vec<Preset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    /// The style fields of a clip edit, as JSON (the editor decides which fields).
    pub style: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Watch {
    pub url: String,
    /// Video ids already seen (only newer uploads get queued).
    pub seen: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Weights {
    pub loudness: f64,
    pub chat: f64,
    pub keywords: f64,
    pub heatmap: f64,
    pub speech_rate: f64,
    pub reactions: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Keyword {
    /// Phrase to match (case-insensitive). A trailing `*` matches any word starting with it.
    pub text: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CaptionStyle {
    pub font: String,
    /// Font size in px at 1080 px output height.
    pub size: u32,
    /// Colors as #RRGGBB.
    pub color: String,
    pub highlight: String,
    pub outline: String,
    /// Vertical position of the caption centre, 0 = top, 1 = bottom.
    pub position: f64,
    pub words_per_line: usize,
    /// "none", "pop", "bounce" or "box".
    pub animation: String,
    /// Add an emoji after words like "haha" or "insane".
    pub emoji: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AvatarSettings {
    pub enabled: bool,
    /// Character pack folder name under characters\ ("default" ships with the app).
    pub pack: String,
    /// dB above the clip's noise floor to open the mouth / close it again (hysteresis).
    pub open_db: f64,
    pub close_db: f64,
    pub scream_db: f64,
    /// Max bounce in px at 1080 px output height.
    pub bounce: f64,
    /// Default placement: centre as fractions of the frame, height as fraction of frame height.
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

fn kw(list: &[(&str, f64)]) -> Vec<Keyword> {
    list.iter().map(|&(t, w)| Keyword { text: t.into(), weight: w }).collect()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            data_dir: String::new(),
            output_dir: String::new(),
            weights: Weights::default(),
            transcript_keywords: kw(&[
                ("no way", 2.0),
                ("oh my god", 2.0),
                ("clip that", 3.0),
                ("let's go", 1.5),
                ("what the", 1.5),
                ("holy", 1.5),
                ("insane", 1.5),
                ("are you kidding", 1.5),
                ("wow", 1.0),
                ("crazy", 1.0),
                ("haha*", 1.5),
                ("يا رجل", 2.0),
                ("والله", 1.5),
                ("يا الهي", 2.0),
                ("مستحيل", 2.0),
                ("يا ساتر", 1.5),
                ("هههه*", 2.0),
            ]),
            chat_keywords: kw(&[
                ("LUL", 1.0),
                ("KEKW", 1.0),
                ("OMEGALUL", 1.5),
                ("LMAO", 1.0),
                ("clip", 2.0),
                ("W", 0.5),
                ("Pog*", 1.0),
                ("هههه*", 1.0),
            ]),
            clip_count: 5,
            min_len: 10.0,
            max_len: 180.0,
            sustain: 0.4,
            max_gap: 4.0,
            pre_roll: 3.0,
            aspect: "9:16".into(),
            whisper_model: crate::models::DEFAULT_MODEL.into(),
            transcribe: true,
            gpu: true,
            youtube_captions: true,
            gentle: false,
            transcribe_scope: "all".into(),
            language: "auto".into(),
            caption: CaptionStyle::default(),
            avatar: AvatarSettings::default(),
            watch: Vec::new(),
            presets: Vec::new(),
        }
    }
}

impl Default for Weights {
    fn default() -> Self {
        Weights { loudness: 1.0, chat: 1.5, keywords: 1.0, heatmap: 1.0, speech_rate: 0.7, reactions: 0.8 }
    }
}

impl Default for CaptionStyle {
    fn default() -> Self {
        CaptionStyle {
            font: "Noto Sans".into(),
            size: 72,
            color: "#FFFFFF".into(),
            highlight: "#FFD400".into(),
            outline: "#000000".into(),
            position: 0.72,
            words_per_line: 4,
            animation: "pop".into(),
            emoji: false,
        }
    }
}

impl Default for AvatarSettings {
    fn default() -> Self {
        AvatarSettings {
            enabled: true,
            pack: "default".into(),
            open_db: 12.0,
            close_db: 8.0,
            scream_db: 30.0,
            bounce: 24.0,
            x: 0.78,
            y: 0.80,
            scale: 0.22,
        }
    }
}

impl Settings {
    fn path() -> std::path::PathBuf {
        paths::config_dir().join("settings.toml")
    }

    /// Missing or unreadable file → defaults (logged).
    pub fn load() -> Settings {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("settings.toml is invalid, using defaults: {e}");
                Settings::default()
            }),
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(paths::config_dir())?;
        std::fs::write(Self::path(), toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[test]
fn round_trips_through_toml() {
    let s = Settings::default();
    let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
    assert_eq!(s, back);
    // Partial files keep defaults for everything else.
    let partial: Settings = toml::from_str("min_len = 20.0\n[weights]\nchat = 3.0\n").unwrap();
    assert_eq!(partial.min_len, 20.0);
    assert_eq!(partial.weights.chat, 3.0);
    assert_eq!(partial.weights.loudness, 1.0);
}
