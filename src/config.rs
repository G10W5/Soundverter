use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioFormat {
    Mp3,
    Wav,
}

impl AudioFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::Wav => "WAV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mp3Quality {
    K128,
    K192,
    K256,
    K320,
}

impl Mp3Quality {
    pub fn kbps(self) -> u32 {
        match self {
            Self::K128 => 128,
            Self::K192 => 192,
            Self::K256 => 256,
            Self::K320 => 320,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::K128 => "128 kbps",
            Self::K192 => "192 kbps",
            Self::K256 => "256 kbps",
            Self::K320 => "320 kbps",
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::K128, Self::K192, Self::K256, Self::K320]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMode {
    None,
    FirefoxProfile { name: String, path: PathBuf },
    CookiesFile(PathBuf),
    OAuthToken(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub output_dir: PathBuf,
    pub audio_format: AudioFormat,
    pub quality: Mp3Quality,
    pub auth_mode: AuthMode,
    pub cached_client_id: Option<String>,
    pub window_width: f32,
    pub window_height: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            output_dir: default_output_dir(),
            audio_format: AudioFormat::Mp3,
            quality: Mp3Quality::K320,
            auth_mode: AuthMode::None,
            cached_client_id: None,
            window_width: 700.0,
            window_height: 620.0,
        }
    }
}

pub fn default_output_dir() -> PathBuf {
    if let Some(user_dirs) = UserDirs::new() {
        if let Some(audio) = user_dirs.audio_dir() {
            let sc = audio.join("SoundCloud Downloads");
            if sc.is_dir() {
                return sc;
            }
        }
        if let Some(dl) = user_dirs.download_dir() {
            return dl.to_path_buf();
        }
        return user_dirs.home_dir().to_path_buf();
    }
    PathBuf::from(".")
}

pub fn settings_path() -> Option<PathBuf> {
    ProjectDirs::from("com", "Soundverter", "Soundverter")
        .map(|dirs| dirs.config_dir().join("settings.json"))
}

impl AppSettings {
    pub fn load() -> Self {
        let Some(path) = settings_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut loaded: Self = serde_json::from_str(&raw).unwrap_or_default();
        if loaded.output_dir.as_os_str().is_empty() {
            loaded.output_dir = default_output_dir();
        }
        if loaded.window_width < 640.0 {
            loaded.window_width = 700.0;
        }
        if loaded.window_height < 580.0 {
            loaded.window_height = 620.0;
        }
        loaded
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = settings_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        fs::write(&path, json).map_err(|e| format!("Failed to save settings: {e}"))
    }
}
