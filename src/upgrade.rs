//! "Upgrade old songs": finds songs in a lossy format (MP3, AAC, Ogg...) and,
//! when asked, 16-bit FLAC that Tidal has in 24-bit, looks each one up on
//! Tidal, and lists the matches for the user to check. The ones they keep are
//! queued at Max quality; once a download is in, the old file is moved to a
//! "Tidepool replaced" folder (see `device_songs::set_aside_in`), never deleted.
//!
//! In the Android app the songs come from Android's media library; on a PC
//! Tidepool reads the music library folder itself.
//!
//! Matching uses the old file's own tags (title, artist, album, ISRC, length),
//! read with lofty, and falls back to Android's media library and the file
//! name. A match is "exact" when the ISRC agrees, "sure" when title, artist and
//! length (±2 s) agree, and "check" when only some of that does: those start
//! unticked.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::TiddlConfig;
use crate::device_songs::{self, Index, Song};
use crate::download::song_match::{base_title, full_title, is_other_version, normalize, quality_rank};
use crate::queue::{Item, Queue};
use crate::tidal::models::{ArtistRef, Track};
use crate::tidal::TidalApi;

/// The running instance, for the download code (`planned`, `finished`).
static CURRENT: OnceLock<Arc<Upgrade>> = OnceLock::new();

/// Wait between Tidal searches, to stay well under its rate limits.
const SEARCH_GAP: Duration = Duration::from_millis(600);

/// Longest wait for one file's tags (SD cards can be slow; damaged files can
/// make the tag reader spin).
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Anything shorter is an alarm, ringtone or other sound, not a song.
const MIN_SONG_SECS: u64 = 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OldSong {
    pub path: String,
    pub size: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Seconds.
    pub duration: u64,
    pub isrc: Option<String>,
    /// "MP3 128 kbps"
    pub quality: String,
    pub score: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NewSong {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: u64,
    /// "Hi-Res FLAC", "FLAC", "AAC 320 kbps"
    pub quality: String,
    /// Tidal image id of the album cover.
    pub cover: Option<String>,
    pub explicit: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Candidate {
    pub old: OldSong,
    pub new: Option<NewSong>,
    /// "exact", "sure", "check" or "none"
    pub confidence: String,
    /// Why, in words: "Same ISRC", "Length differs by 4 s".
    pub reason: String,
    /// "found", "not_found", "queued", "replaced", "kept", "failed"
    pub status: String,
    /// Where the old file went.
    pub moved: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    candidates: Vec<Candidate>,
    scanned_at: i64,
    /// Lossy songs that already have a lossless copy on the phone.
    have_better: usize,
    /// Track id → old file, for queued upgrades.
    plans: HashMap<String, String>,
    error: Option<String>,
    /// The last scan also looked at 16-bit FLAC.
    include_cd: bool,
    /// Files that took too long to read (a damaged file can make the tag
    /// reader spin): skipped from then on.
    unreadable: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    done: usize,
    total: usize,
    current: String,
    /// Why the scan is waiting (Tidal asked to slow down), if it is.
    waiting: Option<String>,
    /// When the scan last moved on (Unix seconds), to tell slow from stuck.
    updated_at: i64,
}

pub struct Upgrade {
    file: PathBuf,
    api: TidalApi,
    config: Arc<tokio::sync::RwLock<TiddlConfig>>,
    queue: Arc<Queue>,
    saved: Mutex<Saved>,
    running: Mutex<Option<Progress>>,
    stop: AtomicBool,
}

impl Upgrade {
    pub fn load(file: PathBuf, api: TidalApi, queue: Arc<Queue>, config: Arc<tokio::sync::RwLock<TiddlConfig>>) -> Arc<Self> {
        let mut saved: Saved = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        // Lists from older builds also held alarms and other short sounds.
        saved.candidates.retain(|c| looks_like_song(&c.old.path, c.old.duration));
        let me =
            Arc::new(Self { file, api, config, queue, saved: Mutex::new(saved), running: Mutex::new(None), stop: AtomicBool::new(false) });
        let _ = CURRENT.set(me.clone());
        me
    }

    fn save(&self) {
        let s = self.saved.lock().unwrap().clone();
        if let Ok(bytes) = serde_json::to_vec(&s) {
            let tmp = self.file.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &self.file);
            }
        }
    }

    pub fn status(&self) -> Value {
        let s = self.saved.lock().unwrap().clone();
        let running = self.running.lock().unwrap().clone();
        json!({
            "available": device_songs::current().is_some() || !on_phone(),
            "phone": on_phone(),
            "includeCd": s.include_cd,
            "running": running.is_some(),
            "progress": running,
            "scannedAt": s.scanned_at,
            "haveBetter": s.have_better,
            "error": s.error,
            "candidates": s.candidates,
        })
    }

    /// Starts a scan in the background. `fresh` searches again for songs
    /// looked up before.
    pub fn scan(self: &Arc<Self>, fresh: bool, include_cd: bool) -> Result<()> {
        if on_phone() && device_songs::current().is_none() {
            bail!("Tidepool can't see the phone's songs yet. Open the app once more and try again.");
        }
        {
            let mut r = self.running.lock().unwrap();
            if r.is_some() {
                return Ok(());
            }
            *r = Some(Progress::default());
        }
        self.stop.store(false, Ordering::Relaxed);
        let me = self.clone();
        tokio::spawn(async move {
            let error = me.clone().run_scan(fresh, include_cd).await.err().map(|e| format!("{e:#}"));
            {
                let mut s = me.saved.lock().unwrap();
                s.error = error;
                s.include_cd = include_cd;
                s.scanned_at = chrono::Utc::now().timestamp();
            }
            me.save();
            *me.running.lock().unwrap() = None;
        });
        Ok(())
    }

    async fn stopped(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn set_progress(&self, f: impl FnOnce(&mut Progress)) {
        if let Some(p) = self.running.lock().unwrap().as_mut() {
            f(p);
            p.updated_at = chrono::Utc::now().timestamp();
        }
    }

    async fn run_scan(self: Arc<Self>, fresh: bool, include_cd: bool) -> Result<()> {
        // Tidal's rate-limit pauses show in the progress instead of looking stuck.
        let me = Arc::downgrade(&self);
        let api = self.api.with_notice(Arc::new(move |line: String| {
            if let Some(me) = me.upgrade() {
                let text = line.trim_start_matches(|c: char| !c.is_alphanumeric()).to_string();
                me.set_progress(|p| p.waiting = Some(text));
            }
        }));
        let unreadable: std::collections::HashSet<String> = self.saved.lock().unwrap().unreadable.iter().cloned().collect();
        let idx = match device_songs::current() {
            Some(idx) => idx,
            None if on_phone() => bail!("No song list from the app"),
            None => {
                let root = self.config.read().await.download.scan_path();
                if !root.is_dir() {
                    bail!("The music library folder {} doesn't exist", root.display());
                }
                let stop = &self.stop;
                let progress = |n: usize| self.set_progress(|p| p.current = format!("{n} songs read"));
                Arc::new(library_index(&root, stop, progress).await)
            }
        };
        let songs: Vec<Song> = idx
            .songs
            .iter()
            .filter(|s| {
                (maybe_lossy(&s.path) || include_cd && ext(&s.path) == "flac")
                    && !in_replaced(&s.path)
                    && s.music != Some(false)
                    && looks_like_song(&s.path, s.duration)
            })
            .cloned()
            .collect();
        let before: HashMap<String, Candidate> = {
            let s = self.saved.lock().unwrap();
            s.candidates.iter().filter(|c| looks_like_song(&c.old.path, c.old.duration)).map(|c| (c.old.path.clone(), c.clone())).collect()
        };
        self.set_progress(|p| p.total = songs.len());
        let mut out: Vec<Candidate> = Vec::new();
        let mut have_better = 0;
        let mut failures = 0;
        for (i, song) in songs.into_iter().enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                // Keep what was not reached yet from the last scan.
                out = merge_keep(std::mem::take(&mut out), &before);
                break;
            }
            self.set_progress(|p| {
                p.done = i;
                p.current = format!("{} – {}", song.artist, song.title);
                p.waiting = None;
            });
            if unreadable.contains(&song.path) {
                continue;
            }
            // Searched before and unchanged: keep the result (and anything queued or done).
            if let Some(c) = before.get(&song.path).filter(|c| c.old.size == song.size) {
                if !fresh || c.status != "found" && c.status != "not_found" {
                    out.push(c.clone());
                    continue;
                }
            }
            let path = PathBuf::from(&song.path);
            let s2 = song.clone();
            let read = tokio::time::timeout(READ_TIMEOUT, tokio::task::spawn_blocking(move || read_old(&path, &s2))).await;
            let old = match read {
                Ok(r) => r.ok().flatten(),
                Err(_) => {
                    tracing::warn!("Upgrade scan: reading {} took too long, skipping it", song.path);
                    self.saved.lock().unwrap().unreadable.push(song.path.clone());
                    None
                }
            };
            let Some(old) = old else { continue };
            // 16-bit FLAC only when asked, and only for 24-bit on Tidal (below).
            let cd = old.score == 1000;
            if old.score > 1000 || cd && !include_cd {
                continue;
            }
            if !looks_like_song(&old.path, old.duration) {
                continue; // the media library didn't know the length
            }
            let pseudo = old_as_track(&old);
            if !cd && idx.find_all(&pseudo).iter().any(|c| c.path != old.path && is_lossless_name(&c.path) && Path::new(&c.path).exists()) {
                have_better += 1;
                continue;
            }
            let found = match self.lookup(&api, &old).await {
                Ok(f) => {
                    failures = 0;
                    f
                }
                Err(e) => {
                    failures += 1;
                    if failures >= 3 {
                        self.saved.lock().unwrap().candidates = merge_keep(out, &before);
                        bail!("Tidal search stopped working: {e:#}");
                    }
                    None
                }
            };
            if self.stop.load(Ordering::Relaxed) {
                continue; // stopped mid-search: not "not found"
            }
            if cd && !found.as_ref().is_some_and(|(_, _, t)| quality_rank(t) >= 3) {
                // Not in 24-bit on Tidal (or not found): nothing to gain.
                tokio::time::sleep(SEARCH_GAP).await;
                continue;
            }
            out.push(match found {
                Some((confidence, reason, t)) => {
                    Candidate { new: Some(new_song(&t)), old, confidence: confidence.into(), reason, status: "found".into(), moved: None }
                }
                None => {
                    Candidate { old, new: None, confidence: "none".into(), reason: String::new(), status: "not_found".into(), moved: None }
                }
            });
            if out.len() % 20 == 0 {
                self.saved.lock().unwrap().candidates = out.clone();
                self.save();
            }
            tokio::time::sleep(SEARCH_GAP).await;
        }
        out.sort_by(|a, b| a.old.artist.to_lowercase().cmp(&b.old.artist.to_lowercase()).then(a.old.title.cmp(&b.old.title)));
        let mut s = self.saved.lock().unwrap();
        s.candidates = out;
        s.have_better = have_better;
        Ok(())
    }

    /// Searches Tidal for an old song: artist and title, then the title alone.
    async fn lookup(&self, api: &TidalApi, old: &OldSong) -> Result<Option<(&'static str, String, Track)>> {
        let main = old_artists(&old.artist).into_iter().nth(1).unwrap_or_default();
        let title = base_or_title(&old.title);
        let mut queries = vec![format!("{main} {title}").trim().to_string()];
        if !main.is_empty() {
            queries.push(title.clone());
        }
        for q in queries {
            // Stop works even while Tidal makes the scan wait.
            let tracks = tokio::select! {
                r = api.search_tracks(&q, 20) => r?,
                _ = self.stopped() => return Ok(None),
            };
            if let Some((c, r, t)) = best_match(old, &tracks) {
                return Ok(Some((c, r, t.clone())));
            }
            tokio::time::sleep(SEARCH_GAP).await;
        }
        Ok(None)
    }

    /// Queues the chosen matches at the best quality.
    pub async fn start(&self, paths: &[String]) -> usize {
        let mut items = Vec::new();
        {
            let mut s = self.saved.lock().unwrap();
            let mut plans = Vec::new();
            for c in s.candidates.iter_mut().filter(|c| paths.contains(&c.old.path)) {
                let Some(n) = c.new.as_ref() else { continue };
                if c.status != "found" && c.status != "failed" {
                    continue;
                }
                c.status = "queued".into();
                plans.push((n.id.to_string(), c.old.path.clone()));
                let item = json!({
                    "id": n.id.to_string(),
                    "title": n.title,
                    "artist": n.artist,
                    "type": "track",
                    "quality": "max",
                    "status": "queue_download",
                    "url": format!("https://tidal.com/browse/track/{}", n.id),
                    "source": "upgrade",
                });
                if let Ok(item) = serde_json::from_value::<Item>(item) {
                    items.push(item);
                }
            }
            s.plans.extend(plans);
        }
        self.save();
        let n = items.len();
        for item in items {
            self.queue.add(item).await;
        }
        n
    }

    /// The old file, if it is one of the listed songs (for the preview player).
    pub fn listed(&self, path: &str) -> bool {
        self.saved.lock().unwrap().candidates.iter().any(|c| c.old.path == path)
    }
}

/// The old file an upgrade of this track should replace.
pub fn planned(track_id: u64) -> Option<String> {
    let me = CURRENT.get()?;
    let s = me.saved.lock().unwrap();
    s.plans.get(&track_id.to_string()).cloned()
}

/// A planned upgrade is done: "replaced" (with where the old file went),
/// "kept" (the download wasn't better) or "failed".
pub fn finished(track_id: u64, status: &str, moved: Option<String>) {
    let Some(me) = CURRENT.get() else { return };
    {
        let mut s = me.saved.lock().unwrap();
        let Some(path) = s.plans.remove(&track_id.to_string()) else { return };
        if let Some(c) = s.candidates.iter_mut().find(|c| c.old.path == path) {
            c.status = status.into();
            c.moved = moved;
        }
    }
    me.save();
}

/// Inside the Android app (songs come from Android's media library).
fn on_phone() -> bool {
    cfg!(target_os = "android") || std::env::var_os("TIDEPOOL_DEVICE_SONGS").is_some()
}

/// On a PC: every song in the library folder, read from the files' tags.
async fn library_index(root: &Path, stop: &AtomicBool, progress: impl Fn(usize)) -> Index {
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == device_songs::REPLACED_DIR {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push(p),
                Ok(t) if t.is_file() => {
                    let path = p.to_string_lossy().into_owned();
                    if maybe_lossy(&path) || is_lossless_name(&path) {
                        files.push((p, e.metadata().map(|m| m.len()).unwrap_or(0)));
                    }
                }
                _ => {}
            }
        }
    }
    let mut songs = Vec::with_capacity(files.len());
    for chunk in files.chunks(50) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let chunk = chunk.to_vec();
        let read = tokio::task::spawn_blocking(move || chunk.iter().map(|(p, size)| song_from_file(p, *size)).collect::<Vec<_>>())
            .await
            .unwrap_or_default();
        songs.extend(read);
        progress(songs.len());
    }
    Index::new(songs)
}

/// Title, artist and length from a file's tags (the file name when untagged).
fn song_from_file(path: &Path, size: u64) -> Song {
    use lofty::config::ParseOptions;
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::prelude::Accessor;
    let f = lofty::probe::Probe::open(path).ok().and_then(|p| p.options(ParseOptions::new().read_cover_art(false)).read().ok());
    let tag = f.as_ref().and_then(|f| f.primary_tag().or_else(|| f.first_tag()));
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Song {
        path: path.to_string_lossy().into_owned(),
        title: tag.and_then(|t| t.title().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).unwrap_or(stem),
        artist: tag.and_then(|t| t.artist().map(|s| s.trim().to_string())).unwrap_or_default(),
        duration: f.as_ref().map(|f| f.properties().duration().as_secs()).unwrap_or(0),
        size,
        music: Some(true),
    }
}

fn merge_keep(mut out: Vec<Candidate>, before: &HashMap<String, Candidate>) -> Vec<Candidate> {
    let seen: std::collections::HashSet<String> = out.iter().map(|c| c.old.path.clone()).collect();
    out.extend(before.values().filter(|c| !seen.contains(&c.old.path)).cloned());
    out
}

fn ext(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Formats that are usually lossy (.m4a can also be ALAC: checked when read).
fn maybe_lossy(path: &str) -> bool {
    matches!(ext(path).as_str(), "mp3" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "wma" | "mp2")
}

fn is_lossless_name(path: &str) -> bool {
    matches!(ext(path).as_str(), "flac" | "wav" | "aiff" | "aif" | "ape" | "wv" | "alac")
}

fn in_replaced(path: &str) -> bool {
    path.replace('\\', "/").contains(&format!("/{}/", device_songs::REPLACED_DIR))
}

/// Not an alarm, ringtone, notification sound, recording, voice note or app
/// sound: at least a minute long (when known) and not in a folder for those.
fn looks_like_song(path: &str, duration: u64) -> bool {
    if duration > 0 && duration < MIN_SONG_SECS {
        return false;
    }
    const FOLDERS: &[&str] = &[
        "alarms",
        "alarm",
        "ringtones",
        "ringtone",
        "notifications",
        "notification",
        "ui",
        "sounds",
        "system sounds",
        "recordings",
        "recorder",
        "voice recorder",
        "sound recorder",
        "soundrecorder",
        "sound_recorder",
        "call",
        "call recordings",
        "callrecord",
        "callrecordings",
        "call_rec",
        "voice notes",
        "voice memos",
        "podcasts",
        "podcast",
        "audiobooks",
        "audiobook",
        "android",
        "miui",
        ".thumbnails",
    ];
    const APPS: &[&str] = &["whatsapp", "telegram", "viber", "messenger", "signal", "discord", "snapchat", "instagram", "tiktok"];
    let lower = path.to_lowercase();
    let folders: Vec<&str> = lower.split(['/', '\\']).collect();
    let folders = &folders[..folders.len().saturating_sub(1)];
    !folders.iter().any(|f| FOLDERS.contains(f) || APPS.iter().any(|a| f.contains(a)))
}

/// The old file's tags and quality; Android's media library and the file name
/// fill in what the tags lack.
fn read_old(path: &Path, song: &Song) -> Option<OldSong> {
    use lofty::config::ParseOptions;
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::prelude::{Accessor, ItemKey};
    let q = device_songs::file_quality(path)?;
    let f = lofty::probe::Probe::open(path).ok()?.options(ParseOptions::new().read_cover_art(false)).read().ok();
    let tag = f.as_ref().and_then(|f| f.primary_tag().or_else(|| f.first_tag()));
    let get = |s: Option<std::borrow::Cow<'_, str>>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let mut title = tag.and_then(|t| get(t.title())).unwrap_or_else(|| song.title.clone());
    let mut artist = tag.and_then(|t| get(t.artist())).unwrap_or_else(|| song.artist.clone());
    let album = tag.and_then(|t| get(t.album())).unwrap_or_default();
    let isrc = tag.and_then(|t| t.get_string(ItemKey::Isrc)).map(|s| s.trim().to_uppercase()).filter(|s| s.len() >= 12);
    let duration = f.as_ref().map(|f| f.properties().duration().as_secs()).filter(|d| *d > 0).unwrap_or(song.duration);
    // No artist tag: "Artist - Title.mp3".
    if artist.is_empty() || artist == "<unknown>" {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some((a, t)) = stem.split_once(" - ") {
            artist = a.trim().to_string();
            if title.is_empty() || normalize(&title) == normalize(&stem) {
                title = t.trim().to_string();
            }
        } else {
            artist.clear();
        }
    }
    if title.is_empty() {
        title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    }
    Some(OldSong { path: song.path.clone(), size: song.size, title, artist, album, duration, isrc, quality: q.label, score: q.score })
}

/// The whole artist field, then each name in it ("A feat. B", "A; B", "A & B").
fn old_artists(field: &str) -> Vec<String> {
    let mut out = vec![field.trim().to_string()];
    let mut parts = vec![field.to_string()];
    for sep in [";", ",", " / ", " & ", " feat. ", " feat ", " ft. ", " ft ", " featuring ", " x ", " X "] {
        parts = parts.iter().flat_map(|p| p.split(sep).map(str::to_string).collect::<Vec<_>>()).collect();
    }
    out.extend(parts.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()));
    out
}

fn old_as_track(old: &OldSong) -> Track {
    Track {
        title: old.title.clone(),
        duration: old.duration,
        isrc: old.isrc.clone(),
        artists: old_artists(&old.artist).into_iter().skip(1).map(|name| ArtistRef { name, ..Default::default() }).collect(),
        ..Default::default()
    }
}

/// The title before "(feat. ...)" or "[Remastered]", which Tidal finds best.
fn base_or_title(title: &str) -> String {
    let end = title.find(['(', '[']).unwrap_or(title.len());
    let base = title[..end].trim();
    if base.is_empty() {
        title.trim().to_string()
    } else {
        base.to_string()
    }
}

/// The Tidal track that is this old song, how sure, and why.
fn best_match<'a>(old: &OldSong, tracks: &'a [Track]) -> Option<(&'static str, String, &'a Track)> {
    let names: Vec<String> = old_artists(&old.artist).iter().map(|a| normalize(a)).filter(|a| !a.is_empty()).collect();
    let whole = names.first().cloned().unwrap_or_default();
    let old_full = normalize(&old.title);
    let old_base = base_title(&old.title);
    let old_is_other = is_other_version(&old.title);
    let old_album = normalize(&old.album);
    let isrc = old.isrc.as_deref();

    tracks
        .iter()
        .filter(|t| t.allow_streaming)
        .filter_map(|t| {
            let diff = if old.duration == 0 || t.duration == 0 { 0 } else { t.duration.abs_diff(old.duration) };
            let same_album = !old_album.is_empty() && normalize(&t.album.title) == old_album;
            if isrc.is_some() && t.isrc.as_deref().map(|i| i.trim().to_uppercase()).as_deref() == isrc && diff <= 10 {
                return Some((3, (same_album, true), "exact", "Same ISRC (recording code)".to_string(), t));
            }
            let same_artist = t.artist.iter().chain(t.artists.iter()).any(|a| {
                let n = normalize(&a.name);
                !n.is_empty() && (names.contains(&n) || (n.len() >= 3 && whole.contains(&n)))
            });
            if !same_artist {
                return None;
            }
            let full = full_title(t);
            if !old_is_other && is_other_version(&full) {
                return None;
            }
            let full_same = normalize(&full) == old_full;
            let title_same = full_same || normalize(&t.title) == old_full;
            let base_same = !old_base.is_empty() && base_title(&full) == old_base;
            // "Song (Live)" for an old "Song": another recording, worth a look.
            let other_take = !full_same && is_other_take(&full) && !is_other_take(&old.title);
            let (level, conf, reason) = if other_take && (title_same || base_same) && diff <= 6 {
                (1, "check", format!("Tidal's is another version: \"{full}\""))
            } else if title_same && diff <= 2 {
                (2, "sure", "Same title, artist and length".to_string())
            } else if title_same && diff <= 6 {
                (1, "check", format!("Length differs by {diff} s"))
            } else if base_same && diff <= 2 {
                (1, "check", format!("Title differs: \"{}\"", full))
            } else {
                return None;
            };
            // The same album makes a near match sure.
            if level == 1 && same_album && diff <= 6 && !other_take {
                return Some((2, (true, full_same), "sure", format!("{reason}, same album"), t));
            }
            Some((level, (same_album, full_same), conf, reason, t))
        })
        .max_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(quality_rank(a.4).cmp(&quality_rank(b.4)))
                .then(b.4.duration.abs_diff(old.duration).cmp(&a.4.duration.abs_diff(old.duration)))
        })
        .map(|(_, _, conf, reason, t)| (conf, reason, t))
}

/// Words that mark another recording of a song (remixes are left out
/// earlier, by `is_other_version`).
fn is_other_take(title: &str) -> bool {
    let n = normalize(title);
    n.split(' ').any(|w| matches!(w, "live" | "acoustic" | "demo" | "unplugged" | "session" | "sessions" | "rehearsal" | "orchestral"))
}

fn new_song(t: &Track) -> NewSong {
    let hires = quality_rank(t) >= 3;
    let quality = match t.audio_quality.as_str() {
        _ if hires => "Hi-Res FLAC",
        "LOSSLESS" => "FLAC",
        "HIGH" => "AAC 320 kbps",
        _ => "AAC 96 kbps",
    };
    let artists: Vec<&str> = if t.artists.is_empty() {
        t.artist.iter().map(|a| a.name.as_str()).collect()
    } else {
        t.artists.iter().map(|a| a.name.as_str()).collect()
    };
    NewSong {
        id: t.id,
        title: full_title(t),
        artist: artists.join(", "),
        album: t.album.title.clone(),
        duration: t.duration,
        quality: quality.into(),
        cover: t.album.cover.clone(),
        explicit: t.explicit.unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tidal(id: u64, title: &str, version: Option<&str>, artist: &str, album: &str, duration: u64, isrc: &str) -> Track {
        Track {
            id,
            title: title.into(),
            version: version.map(Into::into),
            duration,
            isrc: Some(isrc.into()).filter(|s: &String| !s.is_empty()),
            allow_streaming: true,
            audio_quality: "LOSSLESS".into(),
            artists: vec![ArtistRef { name: artist.into(), ..Default::default() }],
            album: crate::tidal::models::TrackAlbum { title: album.into(), ..Default::default() },
            ..Default::default()
        }
    }

    fn old(title: &str, artist: &str, album: &str, duration: u64, isrc: Option<&str>) -> OldSong {
        OldSong {
            path: "/sd/x.mp3".into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration,
            isrc: isrc.map(Into::into),
            ..Default::default()
        }
    }

    fn find(o: &OldSong, tracks: &[Track]) -> Option<(&'static str, u64)> {
        best_match(o, tracks).map(|(c, _, t)| (c, t.id))
    }

    #[test]
    fn isrc_wins() {
        let o = old("Sofia", "Clairo", "Immunity", 188, Some("USUM71904790"));
        let tracks = [
            tidal(1, "Sofia", None, "Clairo", "Immunity", 188, "OTHER0000001"),
            tidal(2, "Sofia", None, "Clairo", "Immunity (Deluxe)", 189, "USUM71904790"),
        ];
        assert_eq!(find(&o, &tracks), Some(("exact", 2)));
    }

    #[test]
    fn title_artist_and_length() {
        let o = old("Angel With A Shotgun", "The Cab", "", 220, None);
        let tracks = [tidal(1, "Angel With a Shotgun", None, "The Cab", "Symphony Soldier", 221, "")];
        assert_eq!(find(&o, &tracks), Some(("sure", 1)));
        // A few seconds off: worth a look.
        let o = old("Angel With A Shotgun", "The Cab", "", 226, None);
        assert_eq!(find(&o, &tracks), Some(("check", 1)));
        // Same album makes it sure again.
        let o = old("Angel With A Shotgun", "The Cab", "Symphony Soldier", 226, None);
        assert_eq!(find(&o, &tracks), Some(("sure", 1)));
        // Too far off, or another artist: no match.
        let o = old("Angel With A Shotgun", "The Cab", "", 260, None);
        assert_eq!(find(&o, &tracks), None);
        let o = old("Angel With A Shotgun", "Nightcore", "", 220, None);
        assert_eq!(find(&o, &tracks), None);
    }

    #[test]
    fn skips_remixes_and_live_takes_unless_the_old_one_is() {
        let o = old("About a Girl", "Nirvana", "", 168, None);
        let tracks = [
            tidal(1, "About a Girl", Some("Live"), "Nirvana", "Unplugged", 168, ""),
            tidal(2, "About a Girl", None, "Nirvana", "Bleach", 169, ""),
        ];
        assert_eq!(find(&o, &tracks), Some(("sure", 2)));
        // Only the live take on Tidal: shown, but to check.
        assert_eq!(find(&o, &tracks[..1]), Some(("check", 1)));
    }

    #[test]
    fn several_artists_in_one_tag() {
        let o = old("Under Pressure", "Queen & David Bowie", "", 248, None);
        let tracks = [tidal(1, "Under Pressure", None, "David Bowie", "Hot Space", 248, "")];
        assert_eq!(find(&o, &tracks), Some(("sure", 1)));
        assert_eq!(old_artists("A feat. B; C")[1..], ["A", "B", "C"]);
    }

    /// An MP3 made by ffmpeg with tags, and one without (artist from the file name).
    #[test]
    fn reads_old_files() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let tagged = dir.path().join("x.mp3");
        let plain = dir.path().join("The Cab - Angel With A Shotgun.mp3");
        for (out, tags) in [
            (
                &tagged,
                vec![
                    "-metadata",
                    "title=Sofia",
                    "-metadata",
                    "artist=Clairo",
                    "-metadata",
                    "album=Immunity",
                    "-metadata",
                    "ISRC=USUM71904790",
                ],
            ),
            (&plain, vec![]),
        ] {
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
                    "-c:a",
                    "libmp3lame",
                    "-b:a",
                    "128k",
                ])
                .args(tags)
                .arg(out)
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                eprintln!("no mp3 encoder, skipping");
                return;
            }
        }
        let song =
            Song { path: tagged.display().to_string(), size: 1, title: "x".into(), artist: "<unknown>".into(), duration: 0, music: None };
        let o = read_old(&tagged, &song).unwrap();
        assert_eq!((o.title.as_str(), o.artist.as_str(), o.album.as_str()), ("Sofia", "Clairo", "Immunity"));
        assert_eq!(o.duration, 3);
        assert!(o.quality.starts_with("MP3"), "{o:?}");
        assert!(o.isrc.as_deref().is_none_or(|i| i == "USUM71904790"), "{o:?}");
        let song = Song {
            path: plain.display().to_string(),
            size: 1,
            title: "The Cab - Angel With A Shotgun".into(),
            artist: "<unknown>".into(),
            duration: 3,
            music: None,
        };
        let o = read_old(&plain, &song).unwrap();
        assert_eq!((o.title.as_str(), o.artist.as_str()), ("Angel With A Shotgun", "The Cab"));
    }

    #[test]
    fn file_names_and_folders() {
        assert!(maybe_lossy("/sd/a.MP3"));
        assert!(!maybe_lossy("/sd/a.flac"));
        assert!(in_replaced("/storage/1234-5678/Tidepool replaced/Music/a.mp3"));
        assert!(looks_like_song("/storage/1234-5678/Music/Adele/Hello.mp3", 295));
        assert!(looks_like_song("/storage/1234-5678/Music/Adele/Hello.mp3", 0));
        assert!(looks_like_song("/storage/emulated/0/Music/Sounds of Blackness/Optimistic.mp3", 250));
        assert!(!looks_like_song("/storage/emulated/0/Music/Adele/Beep.mp3", 12));
        assert!(!looks_like_song("/storage/emulated/0/Alarms/Morning.mp3", 180));
        assert!(!looks_like_song("/storage/emulated/0/Ringtones/Song cut.mp3", 0));
        assert!(!looks_like_song("/storage/emulated/0/Notifications/Ping.ogg", 0));
        assert!(!looks_like_song("/storage/emulated/0/MIUI/sound_recorder/rec 1.mp3", 300));
        assert!(!looks_like_song("/storage/emulated/0/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Audio/AUD-1.opus", 200));
        assert!(!looks_like_song("/storage/emulated/0/Recordings/Call/call 1.m4a", 400));
        assert!(!looks_like_song("/storage/emulated/0/Telegram/Telegram Audio/a.mp3", 200));
        assert_eq!(base_or_title("Seven (feat. Latto)"), "Seven");
    }

    #[tokio::test]
    async fn reads_a_pc_library() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Music");
        std::fs::create_dir_all(lib.join("Clairo")).unwrap();
        std::fs::create_dir_all(lib.join(device_songs::REPLACED_DIR)).unwrap();
        for (path, codec) in [
            (lib.join("Clairo").join("Sofia.mp3"), "libmp3lame"),
            (lib.join("Clairo").join("Bags.flac"), "flac"),
            (lib.join(device_songs::REPLACED_DIR).join("Old.mp3"), "libmp3lame"),
        ] {
            let ok = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
                .args(["-c:a", codec, "-metadata", "artist=Clairo"])
                .arg(&path)
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        std::fs::write(lib.join("cover.jpg"), b"x").unwrap();
        let idx = library_index(&lib, &AtomicBool::new(false), |_| {}).await;
        let mut titles: Vec<_> = idx.songs.iter().map(|s| (s.title.clone(), s.artist.clone())).collect();
        titles.sort();
        assert_eq!(titles, vec![("Bags".to_string(), "Clairo".to_string()), ("Sofia".to_string(), "Clairo".to_string())]);
    }
}
