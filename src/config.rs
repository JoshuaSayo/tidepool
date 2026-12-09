//! tiddl's `config.toml`, read with the same keys and defaults as tiddl 3.4.4.
//! Keeping the format means an existing Tidarr/tiddl config works unchanged.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{expand_home, home_dir};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TiddlConfig {
    pub enable_cache: bool,
    pub debug: bool,
    pub metadata: MetadataConfig,
    pub cover: CoverConfig,
    pub download: DownloadConfig,
    pub m3u: M3uConfig,
    pub templates: TemplatesConfig,
}

impl Default for TiddlConfig {
    fn default() -> Self {
        Self {
            enable_cache: true,
            debug: false,
            metadata: MetadataConfig::default(),
            cover: CoverConfig::default(),
            download: DownloadConfig::default(),
            m3u: M3uConfig::default(),
            templates: TemplatesConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MetadataConfig {
    pub enable: bool,
    pub lyrics: bool,
    pub cover: bool,
    pub album_review: bool,
}

impl Default for MetadataConfig {
    fn default() -> Self {
        Self { enable: true, lyrics: false, cover: false, album_review: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CoverConfig {
    pub save: bool,
    pub size: u32,
    pub allowed: Vec<String>,
    pub templates: CoverTemplates,
}

impl Default for CoverConfig {
    fn default() -> Self {
        Self { save: false, size: 1280, allowed: vec![], templates: CoverTemplates::default() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CoverTemplates {
    pub track: String,
    pub album: String,
    pub playlist: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadConfig {
    pub track_quality: String,
    pub video_quality: String,
    pub skip_existing: bool,
    pub threads_count: usize,
    pub download_path: String,
    pub scan_path: String,
    pub singles_filter: String,
    pub videos_filter: String,
    pub update_mtime: bool,
    pub rewrite_metadata: bool,
    pub write_lrc_file: bool,
    pub match_existing_path_case: bool,
    pub atmos_filter: String,
    /// Tidepool-only: pauses between Max quality songs, to look less like a
    /// bulk downloader to Tidal. "off", "short", "normal" or "long".
    pub max_pacing: String,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        let default_path = default_download_path().to_string_lossy().into_owned();
        Self {
            track_quality: "high".into(),
            video_quality: "fhd".into(),
            skip_existing: true,
            threads_count: 4,
            download_path: default_path.clone(),
            scan_path: String::new(),
            singles_filter: "none".into(),
            videos_filter: "none".into(),
            update_mtime: false,
            rewrite_metadata: false,
            write_lrc_file: false,
            match_existing_path_case: false,
            atmos_filter: "none".into(),
            max_pacing: "normal".into(),
        }
    }
}

impl DownloadConfig {
    pub fn download_path(&self) -> PathBuf {
        expand_home(&self.download_path)
    }

    /// tiddl: the scan path follows the download path unless set explicitly.
    pub fn scan_path(&self) -> PathBuf {
        if self.scan_path.trim().is_empty() {
            self.download_path()
        } else {
            expand_home(&self.scan_path)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct M3uConfig {
    pub save: bool,
    pub allowed: Vec<String>,
    pub templates: M3uTemplates,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct M3uTemplates {
    pub album: String,
    pub playlist: String,
    pub mix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TemplatesConfig {
    pub default: String,
    pub track: String,
    pub video: String,
    pub album: String,
    pub playlist: String,
    pub mix: String,
}

impl Default for TemplatesConfig {
    fn default() -> Self {
        Self {
            default: "{album.artist}/{album.title}/{item.title}".into(),
            track: String::new(),
            video: String::new(),
            album: String::new(),
            playlist: String::new(),
            mix: String::new(),
        }
    }
}

impl TemplatesConfig {
    fn or_default<'a>(&'a self, t: &'a str) -> &'a str {
        if t.is_empty() {
            &self.default
        } else {
            t
        }
    }
    pub fn track(&self) -> &str {
        self.or_default(&self.track)
    }
    pub fn video(&self) -> &str {
        self.or_default(&self.video)
    }
    pub fn album(&self) -> &str {
        self.or_default(&self.album)
    }
    pub fn playlist(&self) -> &str {
        self.or_default(&self.playlist)
    }
    pub fn mix(&self) -> &str {
        self.or_default(&self.mix)
    }
}

pub fn default_download_path() -> PathBuf {
    // The Android app picks the phone's Music folder (or the SD card's).
    let library = crate::settings::env("TIDEPOOL_LIBRARY");
    if !library.is_empty() {
        return PathBuf::from(library);
    }
    home_dir().unwrap_or_else(|| PathBuf::from(".")).join("Music").join("Tidepool")
}

/// Result of reading `config.toml`: the typed config, the raw document for the
/// UI, and any errors to show in the settings dialog.
pub struct LoadedConfig {
    pub config: TiddlConfig,
    pub raw: serde_json::Value,
    pub errors: Vec<String>,
}

pub fn load(path: &Path) -> LoadedConfig {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            return LoadedConfig {
                config: TiddlConfig::default(),
                raw: serde_json::json!({}),
                errors: vec![format!("Config file error: {e}")],
            }
        }
    };
    parse(&text)
}

pub fn parse(text: &str) -> LoadedConfig {
    let raw: serde_json::Value = match toml::from_str::<toml::Value>(text) {
        Ok(v) => serde_json::to_value(v).unwrap_or_default(),
        Err(e) => {
            return LoadedConfig {
                config: TiddlConfig::default(),
                raw: serde_json::json!({}),
                errors: vec![format!("Config file error: {e}")],
            }
        }
    };
    match toml::from_str::<TiddlConfig>(text) {
        Ok(config) => {
            let mut errors = vec![];
            if config.templates.default.is_empty() {
                errors.push("Default template cannot be empty.".into());
            }
            LoadedConfig { config, raw, errors }
        }
        Err(e) => LoadedConfig { config: TiddlConfig::default(), raw, errors: vec![format!("Config file error: {e}")] },
    }
}

/// Written on first start. Same options and comments as Tidarr's bundled
/// config, with paths pointing at the user's Music folder instead of `/music`.
pub fn default_config_toml() -> String {
    let music = default_download_path();
    let music = music.to_string_lossy().replace('\\', "/");
    DEFAULT_CONFIG_TEMPLATE.replace("{{MUSIC}}", &music)
}

const DEFAULT_CONFIG_TEMPLATE: &str = r#"# Tidepool download settings, in tiddl's `config.toml` format.
# All options: https://github.com/oskvr37/tiddl/blob/main/docs/config.example.toml
# Path templating: https://github.com/oskvr37/tiddl/blob/main/docs/templating.md
# Short names from older tiddl versions work too, e.g. default = "{artist}/{title}"

enable_cache = true
debug = false

[templates]
default = "{album.artist}/{album.date:%Y} - {album.title}/{item.number:02d}. {item.title_version}"
# track = "track/{album.artist}/{album.date:%Y} - {album.title}/{item.artist} - {item.title_version}"
# album = "album/{album.artist}/{album.date:%Y} - {album.title}/{item.number:02d}. {item.title_version}"
# playlist = "playlist/{playlist.title}/{playlist.index:02d}. {item.artist} - {item.title_version}"
# mix = "mix/{playlist.title}/{item.artist} - {item.title_version}"
video = "{album.artist}/videos/{item.artist}/{item.artist} - {item.title}"

[download]
# low - 96 kbps m4a, normal - 320 kbps m4a, high - 16-bit 44.1 kHz FLAC, max - up to 24-bit 192 kHz FLAC
track_quality = "high"
# sd - 360p, hd - 720p, fhd - 1080p
video_quality = "fhd"
skip_existing = true
threads_count = 4
# Where finished downloads go (your music library)
download_path = "{{MUSIC}}"
# Where to look for files you already have (defaults to download_path)
scan_path = "{{MUSIC}}"
# "none" albums only, "only" singles/EPs only, "include" both
singles_filter = "none"
# "none" skip videos, "only" videos only, "allow" both,
# "audio" in playlists and mixes, download the song of each music video instead
videos_filter = "none"
update_mtime = false
rewrite_metadata = false
write_lrc_file = false
match_existing_path_case = false
# "none" stereo only, "only" Dolby Atmos only, "allow" both
atmos_filter = "none"
# Pauses between songs at max quality, so Tidal sees a person, not a bulk downloader:
# "off", "short" (2-5 s), "normal" (3-8 s, 1 min every 30 songs), "long" (8-15 s, 2 min every 20 songs)
max_pacing = "normal"

[metadata]
enable = true
lyrics = true
cover = true
album_review = false

[cover]
save = false
size = 1280
allowed = [
  # "track",
  # "album",
  # "playlist"
]

[cover.templates]
# track = "tracks/{item.id}"
# album = "albums/{album.artist} - {album.title}"
# playlist = "playlists/{playlist.title}"

[m3u]
save = true
# "album", "mix", "playlist"
allowed = ["playlist"]

[m3u.templates]
playlist = "m3u/{type}/{playlist.title}"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_parses() {
        let loaded = parse(&default_config_toml());
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        assert_eq!(loaded.config.download.track_quality, "high");
        assert!(loaded.config.m3u.save);
        assert_eq!(loaded.config.templates.playlist(), loaded.config.templates.default);
        assert_eq!(loaded.raw["download"]["threads_count"], 4);
    }

    #[test]
    fn tidarr_config_parses() {
        let text = r#"
[templates]
default = "{album.artist}/{album.title}/{item.title}"
[download]
download_path = "/music"
"#;
        let loaded = parse(text);
        assert!(loaded.errors.is_empty());
        assert_eq!(loaded.config.download.scan_path(), PathBuf::from("/music"));
    }

    #[test]
    fn bad_toml_reports_error() {
        let loaded = parse("[download\nx=");
        assert_eq!(loaded.errors.len(), 1);
    }
}
