//! Songs already on the phone, from Android's media library: the Android app
//! writes them to the file named by `TIDEPOOL_DEVICE_SONGS`, with the "Skip
//! songs already on this phone" setting. Before downloading a track, Tidepool
//! looks for the same song there, wherever it is (SD card, other folders, other
//! apps), so songs copied by cable aren't downloaded again.
//!
//! With "Replace lower-quality copies" on, a song that is only on the phone in
//! a lossy format (or a much lower bitrate) is downloaded anyway, and the old
//! file is moved to a "Tidepool replaced" folder on the same storage (with a
//! `.nomedia` file so players ignore it), never deleted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::json;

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
    /// Android's media library says whether this is music, or an alarm,
    /// ringtone, notification sound, recording, podcast... (None: older app).
    pub music: Option<bool>,
}

/// What the app writes: the songs, and whether to replace lower-quality copies.
/// (Older app builds wrote just the list.)
#[derive(Deserialize)]
#[serde(untagged)]
enum DeviceFile {
    Songs(Vec<Song>),
    Full {
        #[serde(default = "yes")]
        skip: bool,
        #[serde(default, rename = "replaceLower")]
        replace_lower: bool,
        #[serde(default)]
        songs: Vec<Song>,
    },
}

fn yes() -> bool {
    true
}

/// Songs by normalized title (with and without bracketed parts).
#[derive(Default)]
pub struct Index {
    by_title: HashMap<String, Vec<Song>>,
    /// (lowercase file name, size)
    files: std::collections::HashSet<(String, u64)>,
    /// Skip Tidal songs the phone already has ("Skip songs already on the phone").
    pub skip: bool,
    /// Download a better version of songs the phone has in lower quality.
    pub replace_lower: bool,
    /// Every song, for "Upgrade old songs".
    pub songs: Vec<Song>,
}

impl Index {
    pub fn new(songs: Vec<Song>) -> Self {
        let mut by_title: HashMap<String, Vec<Song>> = HashMap::new();
        let mut files = std::collections::HashSet::new();
        for s in &songs {
            if s.size > 0 {
                let name = s.path.rsplit(['/', '\\']).next().unwrap_or(&s.path).to_lowercase();
                files.insert((name, s.size));
            }
            for key in title_keys(&s.title) {
                by_title.entry(key).or_default().push(s.clone());
            }
        }
        Self { by_title, files, skip: true, replace_lower: false, songs }
    }

    /// A file with this name and size is somewhere on the phone (e.g. copied
    /// from the laptop by cable).
    pub fn has_file(&self, name: &str, size: u64) -> bool {
        self.files.contains(&(name.to_lowercase(), size))
    }

    /// A song on the phone that is this track: same title (allowing for a
    /// version in brackets), one of its artists, and about the same length.
    #[cfg(test)]
    pub fn find(&self, t: &Track) -> Option<&Song> {
        self.find_all(t).into_iter().next()
    }

    /// Every copy of this track on the phone (the same file can be listed once
    /// per title key, so duplicates are removed).
    pub fn find_all(&self, t: &Track) -> Vec<&Song> {
        let mut titles = title_keys(&t.title);
        if let Some(v) = t.version.as_deref().filter(|v| !v.is_empty()) {
            titles.extend(title_keys(&format!("{} ({v})", t.title)));
        }
        let artists: Vec<String> = t.artists.iter().chain(t.artist.iter()).map(|a| norm(&a.name)).filter(|a| !a.is_empty()).collect();
        let mut out: Vec<&Song> = Vec::new();
        for s in titles.iter().filter_map(|k| self.by_title.get(k)).flatten() {
            let song_artist = norm(&s.artist);
            let artist_ok = artists.is_empty() || artists.iter().any(|a| song_artist.contains(a.as_str()) || a.contains(&song_artist));
            let length_ok = s.duration == 0 || t.duration == 0 || s.duration.abs_diff(t.duration) <= 3;
            if artist_ok && length_ok && !song_artist.is_empty() && !out.iter().any(|o| o.path == s.path) {
                out.push(s);
            }
        }
        out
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

/// The phone's songs, read again when the app rewrites the file. None outside
/// the Android app (no file).
pub fn current() -> Option<std::sync::Arc<Index>> {
    let file = std::env::var_os("TIDEPOOL_DEVICE_SONGS").map(PathBuf::from)?;
    let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok()?;
    let mut cache = CACHE.lock().unwrap();
    if let Some((p, m, idx)) = cache.as_ref() {
        if *p == file && *m == modified {
            return Some(idx.clone());
        }
    }
    let idx = std::sync::Arc::new(load(&file));
    *cache = Some((file, modified, idx.clone()));
    Some(idx)
}

fn load(file: &Path) -> Index {
    match std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<DeviceFile>(&b).ok()) {
        Some(DeviceFile::Songs(songs)) => Index::new(songs),
        Some(DeviceFile::Full { skip, replace_lower, songs }) => Index { skip, replace_lower, ..Index::new(songs) },
        None => Index::default(),
    }
}

// ---- Replacing lower-quality copies ----------------------------------------

/// Folder, at the top of the storage the old file is on, for replaced copies.
pub const REPLACED_DIR: &str = "Tidepool replaced";

/// How good a file sounds, to compare copies: lossy files score their bitrate
/// in kbps (at most 999), lossless files 1000 (CD quality) or 1100 (hi-res).
#[derive(Debug, Clone, PartialEq)]
pub struct Quality {
    pub score: u32,
    /// "MP3 128 kbps", "FLAC 16-bit 44.1 kHz"
    pub label: String,
}

/// Reads the audio properties (not the tags) of a file.
pub fn file_quality(path: &Path) -> Option<Quality> {
    use lofty::config::ParseOptions;
    use lofty::file::{AudioFile, FileType, TaggedFileExt};
    let f = lofty::probe::Probe::open(path).ok()?.options(ParseOptions::new().read_tags(false).read_cover_art(false)).read().ok()?;
    let p = f.properties();
    let kind = f.file_type();
    let bits = p.bit_depth();
    let lossless = matches!(kind, FileType::Flac | FileType::Wav | FileType::Aiff | FileType::Ape | FileType::WavPack)
        || (kind == FileType::Mp4 && bits.is_some());
    let name = match kind {
        FileType::Mpeg => "MP3",
        FileType::Mp4 if lossless => "ALAC",
        FileType::Mp4 | FileType::Aac => "AAC",
        FileType::Flac => "FLAC",
        FileType::Vorbis => "Ogg Vorbis",
        FileType::Opus => "Opus",
        FileType::Wav => "WAV",
        FileType::Aiff => "AIFF",
        _ => "Audio",
    };
    if lossless {
        let rate = p.sample_rate().unwrap_or(44_100);
        let depth = bits.unwrap_or(16);
        let score = if depth > 16 || rate > 48_000 { 1100 } else { 1000 };
        Some(Quality { score, label: format!("{name} {depth}-bit {:.1} kHz", rate as f64 / 1000.0) })
    } else {
        let kbps = p.audio_bitrate().or(p.overall_bitrate()).unwrap_or(0);
        Some(Quality { score: kbps.min(999), label: format!("{name} {kbps} kbps") })
    }
}

/// True when `new` is clearly better than `old`: lossless over lossy, or a
/// lossy file more than 64 kbps higher. Lossless copies are never replaced.
pub fn better(new: u32, old: u32) -> bool {
    old < 1000 && (new >= 1000 || new > old + 64)
}

/// For a song the user picked in "Upgrade old songs": also a 24-bit copy over a
/// 16-bit one.
pub fn better_upgrade(new: u32, old: u32) -> bool {
    better(new, old) || (new > 1000 && old == 1000)
}

/// Moves a replaced copy to the "Tidepool replaced" folder on its own storage
/// (keeping its folders), and notes it for the app, which tells Android's
/// media library. Returns where it went. On a PC, with the music library
/// folder: the folder is next to the library (out of the music players'
/// sight), keeping the old file's folders inside the library.
pub fn set_aside_in(old: &Path, title: &str, library: Option<&Path>) -> std::io::Result<PathBuf> {
    let (root, rel) = match library.and_then(|lib| old.strip_prefix(lib).ok().map(|rel| (lib, rel))) {
        Some((lib, rel)) => (lib.parent().unwrap_or(lib).to_path_buf(), rel.to_path_buf()),
        None => volume_split(old),
    };
    let dir = root.join(REPLACED_DIR);
    std::fs::create_dir_all(&dir)?;
    let nomedia = dir.join(".nomedia");
    if !nomedia.exists() {
        std::fs::write(&nomedia, b"")?;
    }
    let mut dest = dir.join(&rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = dest.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut n = 2;
    while dest.exists() {
        dest.set_file_name(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    if std::fs::rename(old, &dest).is_err() {
        std::fs::copy(old, &dest)?;
        std::fs::remove_file(old)?;
    }
    record_replaced(old, &dest, title);
    Ok(dest)
}

/// Splits `/storage/<volume>/rest` (or `/storage/emulated/<user>/rest`) into
/// the storage's top folder and the rest. Other paths: parent folder and name.
fn volume_split(p: &Path) -> (PathBuf, PathBuf) {
    let comps: Vec<_> = p.components().collect();
    let text = p.to_string_lossy();
    let n = if text.starts_with("/storage/emulated/") {
        4
    } else if text.starts_with("/storage/") {
        3
    } else if text.starts_with("/sdcard/") {
        2
    } else {
        comps.len().saturating_sub(1)
    };
    let n = n.min(comps.len().saturating_sub(1));
    (comps[..n].iter().collect(), comps[n..].iter().collect())
}

/// `replaced.jsonl` next to the app's song list.
fn record_replaced(old: &Path, moved: &Path, title: &str) {
    let Some(file) = std::env::var_os("TIDEPOOL_DEVICE_SONGS").map(PathBuf::from) else { return };
    let log = file.with_file_name("replaced.jsonl");
    let line = json!({ "at": chrono::Utc::now().timestamp(), "title": title, "old": old, "moved": moved }).to_string();
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::models::ArtistRef;

    #[test]
    fn set_aside_next_to_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Tidepool");
        std::fs::create_dir_all(lib.join("Artist")).unwrap();
        let old = lib.join("Artist").join("Song.flac");
        std::fs::write(&old, b"x").unwrap();
        let moved = set_aside_in(&old, "Song", Some(&lib)).unwrap();
        assert_eq!(moved, dir.path().join(REPLACED_DIR).join("Artist").join("Song.flac"));
        assert!(!old.exists() && moved.exists());
    }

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
        Song { path: format!("/sd/{title}.flac"), title: title.into(), artist: artist.into(), duration, size: 100, music: None }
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
    fn reads_both_file_formats() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.json");
        std::fs::write(&old, r#"[{"path":"/sd/a.mp3","title":"A","artist":"B","duration":100,"size":5}]"#).unwrap();
        let idx = load(&old);
        assert!(!idx.replace_lower);
        assert!(idx.has_file("a.mp3", 5));
        let new = dir.path().join("new.json");
        std::fs::write(&new, r#"{"replaceLower":true,"songs":[{"path":"/sd/a.mp3","title":"A","artist":"B","duration":100,"size":5}]}"#)
            .unwrap();
        let idx = load(&new);
        assert!(idx.replace_lower);
        assert_eq!(idx.find_all(&track("A", None, "B", 100)).len(), 1);
    }

    #[test]
    fn only_lossy_copies_are_replaced() {
        assert!(better(1000, 320)); // FLAC over MP3 320
        assert!(better(1100, 128));
        assert!(better(320, 128)); // AAC 320 over MP3 128
        assert!(!better(320, 320));
        assert!(!better(320, 256));
        assert!(!better(1100, 1000)); // never touch lossless copies
        assert!(better_upgrade(1100, 1000)); // unless the user picked the song
        assert!(!better_upgrade(1000, 1000));
        assert!(!better_upgrade(1100, 1100));
        assert!(!better(1000, 1000));
    }

    /// Real files made by ffmpeg: an MP3, an AAC .m4a and a FLAC.
    #[test]
    fn reads_the_quality_of_real_files() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str, codec: &[&str]| {
            let out = dir.path().join(name);
            let ok = std::process::Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=3",
                    "-ac",
                    "2",
                    "-ar",
                    "44100",
                ])
                .args(codec)
                .arg(&out)
                .status()
                .is_ok_and(|s| s.success());
            ok.then_some(out)
        };
        if let Some(mp3) = make("a.mp3", &["-c:a", "libmp3lame", "-b:a", "128k"]) {
            let q = file_quality(&mp3).unwrap();
            assert!(q.score < 200 && q.score > 100, "{q:?}");
            assert!(q.label.starts_with("MP3"), "{q:?}");
        }
        if let Some(m4a) = make("a.m4a", &["-c:a", "aac", "-b:a", "256k"]) {
            let q = file_quality(&m4a).unwrap();
            assert!(q.score < 1000, "{q:?}");
            assert!(q.label.starts_with("AAC"), "{q:?}");
        }
        let flac = make("a.flac", &["-c:a", "flac", "-sample_fmt", "s16"]).unwrap();
        let q = file_quality(&flac).unwrap();
        assert_eq!(q.score, 1000, "{q:?}");
        assert_eq!(q.label, "FLAC 16-bit 44.1 kHz");
        assert!(better(q.score, 128));
    }

    #[test]
    fn replaced_copies_go_to_the_top_of_their_storage() {
        let (root, rel) = volume_split(Path::new("/storage/6231-3464/Music/MusicOld/Songs/a.mp3"));
        assert_eq!(root, Path::new("/storage/6231-3464"));
        assert_eq!(rel, Path::new("Music/MusicOld/Songs/a.mp3"));
        let (root, rel) = volume_split(Path::new("/storage/emulated/0/Music/a.mp3"));
        assert_eq!(root, Path::new("/storage/emulated/0"));
        assert_eq!(rel, Path::new("Music/a.mp3"));
        let (root, rel) = volume_split(Path::new("/home/me/a.mp3"));
        assert_eq!(root, Path::new("/home/me"));
        assert_eq!(rel, Path::new("a.mp3"));

        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Clairo - Sofia.mp3");
        std::fs::write(&old, b"old").unwrap();
        let moved = set_aside_in(&old, "Sofia", None).unwrap();
        assert!(!old.exists());
        assert_eq!(moved, dir.path().join(REPLACED_DIR).join("Clairo - Sofia.mp3"));
        assert!(dir.path().join(REPLACED_DIR).join(".nomedia").exists());
        // A second copy with the same name doesn't overwrite the first.
        std::fs::write(&old, b"old2").unwrap();
        let moved2 = set_aside_in(&old, "Sofia", None).unwrap();
        assert_eq!(moved2, dir.path().join(REPLACED_DIR).join("Clairo - Sofia (2).mp3"));
        assert_eq!(std::fs::read(moved).unwrap(), b"old");
    }

    #[test]
    fn artists_can_be_listed_together() {
        let idx = Index::new(vec![song("Under Pressure", "Queen; David Bowie", 248)]);
        assert!(idx.find(&track("Under Pressure", None, "David Bowie", 248)).is_some());
        assert!(idx.has_file("UNDER PRESSURE.flac", 100));
        assert!(!idx.has_file("Under Pressure.flac", 101));
    }
}
