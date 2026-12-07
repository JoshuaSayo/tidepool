//! Songs already on the phone, from Android's media library: the Android app
//! writes them to the file named by `TIDEPOOL_DEVICE_SONGS` (only while "Skip
//! songs already on this phone" is on). Before downloading a track, Tidepool
//! looks for the same song there, wherever it is (SD card, other folders, other
//! apps), so songs copied by cable aren't downloaded again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Deserialize;

use crate::tidal::models::Track;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Song {
    pub path: String,
    pub title: String,
    pub artist: String,
    /// Seconds; 0 when unknown.
    pub duration: u64,
    /// Bytes; 0 when unknown.
    pub size: u64,
}

/// Songs by normalized title (with and without bracketed parts).
#[derive(Default)]
pub struct Index {
    by_title: HashMap<String, Vec<Song>>,
    /// (lowercase file name, size)
    files: std::collections::HashSet<(String, u64)>,
}

impl Index {
    pub fn new(songs: Vec<Song>) -> Self {
        let mut by_title: HashMap<String, Vec<Song>> = HashMap::new();
        let mut files = std::collections::HashSet::new();
        for s in songs {
            if s.size > 0 {
                let name = s.path.rsplit(['/', '\\']).next().unwrap_or(&s.path).to_lowercase();
                files.insert((name, s.size));
            }
            for key in title_keys(&s.title) {
                by_title.entry(key).or_default().push(s.clone());
            }
        }
        Self { by_title, files }
    }

    /// A file with this name and size is somewhere on the phone (e.g. copied
    /// from the laptop by cable).
    pub fn has_file(&self, name: &str, size: u64) -> bool {
        self.files.contains(&(name.to_lowercase(), size))
    }

    /// A song on the phone that is this track: same title (allowing for a
    /// version in brackets), one of its artists, and about the same length.
    pub fn find(&self, t: &Track) -> Option<&Song> {
        let mut titles = title_keys(&t.title);
        if let Some(v) = t.version.as_deref().filter(|v| !v.is_empty()) {
            titles.extend(title_keys(&format!("{} ({v})", t.title)));
        }
        let artists: Vec<String> = t.artists.iter().chain(t.artist.iter()).map(|a| norm(&a.name)).filter(|a| !a.is_empty()).collect();
        titles.iter().filter_map(|k| self.by_title.get(k)).flatten().find(|s| {
            let song_artist = norm(&s.artist);
            let artist_ok = artists.is_empty() || artists.iter().any(|a| song_artist.contains(a.as_str()) || a.contains(&song_artist));
            let length_ok = s.duration == 0 || t.duration == 0 || s.duration.abs_diff(t.duration) <= 3;
            artist_ok && length_ok && !song_artist.is_empty()
        })
    }
}

/// Lowercase letters and digits only.
pub fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The title as is, and without anything in brackets ("Song (Remastered)" → "song").
fn title_keys(title: &str) -> Vec<String> {
    let mut plain = String::new();
    let mut depth = 0u32;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let mut keys = vec![norm(title)];
    let p = norm(&plain);
    if !p.is_empty() && p != keys[0] {
        keys.push(p);
    }
    keys.retain(|k| !k.is_empty());
    keys
}

static CACHE: Mutex<Option<(PathBuf, SystemTime, std::sync::Arc<Index>)>> = Mutex::new(None);

/// The phone's songs, read again when the app rewrites the file. None when the
/// feature is off (no file).
pub fn current() -> Option<std::sync::Arc<Index>> {
    let file = std::env::var_os("TIDEPOOL_DEVICE_SONGS").map(PathBuf::from)?;
    let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok()?;
    let mut cache = CACHE.lock().unwrap();
    if let Some((p, m, idx)) = cache.as_ref() {
        if *p == file && *m == modified {
            return Some(idx.clone());
        }
    }
    let idx = std::sync::Arc::new(Index::new(load(&file)));
    *cache = Some((file, modified, idx.clone()));
    Some(idx)
}

fn load(file: &Path) -> Vec<Song> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::models::ArtistRef;

    fn track(title: &str, version: Option<&str>, artist: &str, duration: u64) -> Track {
        Track {
            title: title.into(),
            version: version.map(Into::into),
            duration,
            artists: vec![ArtistRef { name: artist.into(), ..Default::default() }],
            ..Default::default()
        }
    }

    fn song(title: &str, artist: &str, duration: u64) -> Song {
        Song { path: format!("/sd/{title}.flac"), title: title.into(), artist: artist.into(), duration, size: 100 }
    }

    #[test]
    fn finds_the_same_song_with_small_differences() {
        let idx = Index::new(vec![song("Bohemian Rhapsody (Remastered 2011)", "Queen", 355), song("Other", "Queen", 200)]);
        assert!(idx.find(&track("Bohemian Rhapsody", Some("Remastered 2011"), "Queen", 354)).is_some());
        assert!(idx.find(&track("Bohemian Rhapsody", None, "QUEEN", 356)).is_some());
        // Different length: a live take or another recording.
        assert!(idx.find(&track("Bohemian Rhapsody", Some("Live"), "Queen", 420)).is_none());
        // Different artist.
        assert!(idx.find(&track("Bohemian Rhapsody", None, "Panic! at the Disco", 355)).is_none());
    }

    #[test]
    fn artists_can_be_listed_together() {
        let idx = Index::new(vec![song("Under Pressure", "Queen; David Bowie", 248)]);
        assert!(idx.find(&track("Under Pressure", None, "David Bowie", 248)).is_some());
        assert!(idx.has_file("UNDER PRESSURE.flac", 100));
        assert!(!idx.has_file("Under Pressure.flac", 101));
    }
}
