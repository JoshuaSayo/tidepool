//! The download engine: a native port of `tiddl download`.
//!
//! A [`Job`] is one queue item (an album, a playlist, ...). The engine expands
//! it into tracks/videos, downloads them with `threads_count` in parallel into
//! the item's processing folder, tags them, and writes covers and m3u files.

pub mod flac;
pub mod pacing;
pub mod song_match;
pub mod stream;
pub mod tags;
pub mod template;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use futures_util::{stream as fstream, StreamExt};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

use crate::config::TiddlConfig;
use crate::tidal::models::{Album, CreditsEntry, Media, Playlist, RawItem, Track, Video};
use crate::tidal::{ApiError, TidalApi};
use template::{Context, Val};

/// Segments of one file downloaded at the same time.
const SEGMENTS_IN_FLIGHT: usize = 4;

/// What the queue asks the engine to download.
#[derive(Debug, Clone)]
pub struct Job {
    /// Tidarr content type: album, track, playlist, mix, video, artist,
    /// artist_videos, favorite_tracks, favorite_videos, favorite_playlists, favorite_artists.
    pub kind: String,
    pub id: String,
    /// Display title (used as the playlist name of a mix).
    pub title: String,
    /// low / normal / high / max
    pub quality: String,
    pub atmos_filter: Option<String>,
    /// Processing folder for this job; files are moved to the library afterwards.
    pub out_dir: PathBuf,
}

/// Where the engine reports what it is doing.
pub trait Reporter: Send + Sync {
    fn log(&self, line: String);
    fn progress(&self, done: u32, total: u32);
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub downloaded: u32,
    pub existing: u32,
    pub failed: u32,
    pub network_error: bool,
    pub rate_limited: bool,
}

#[derive(Default)]
struct Counters {
    downloaded: AtomicU32,
    existing: AtomicU32,
    failed: AtomicU32,
    done: AtomicU32,
    total: AtomicU32,
    network: std::sync::atomic::AtomicBool,
    rate_limited: std::sync::atomic::AtomicBool,
}

pub fn tidal_track_quality(q: &str) -> &'static str {
    match q {
        "low" => "LOW",
        "normal" => "HIGH",
        "max" => "HI_RES_LOSSLESS",
        _ => "LOSSLESS",
    }
}

pub fn tidal_video_quality(q: &str) -> &'static str {
    match q {
        "sd" => "LOW",
        "hd" => "MEDIUM",
        _ => "HIGH",
    }
}

const FLAC_QUALITIES: [&str; 2] = ["LOSSLESS", "HI_RES_LOSSLESS"];

/// The `device_songs::Quality` score a download of this track should have.
fn expected_score(quality: &str, t: &Track) -> u32 {
    if FLAC_QUALITIES.contains(&quality) && FLAC_QUALITIES.contains(&t.audio_quality.as_str()) {
        let hires = quality == "HI_RES_LOSSLESS"
            && (t.audio_quality == "HI_RES_LOSSLESS" || t.media_metadata.tags.iter().any(|x| x == "HIRES_LOSSLESS"));
        if hires {
            1100
        } else {
            1000
        }
    } else if quality == "LOW" {
        96
    } else {
        320
    }
}

/// Copies of a track already on the phone: one to keep (so the download is
/// skipped), or, when replacing is on, the lower-quality ones to set aside
/// after downloading. Copies whose file is gone (stale media library) don't
/// count; copies whose quality can't be read are kept.
fn sort_copies(
    copies: Vec<crate::device_songs::Song>,
    expected: u32,
    skip: bool,
    replace_lower: bool,
) -> (Option<crate::device_songs::Song>, Vec<(crate::device_songs::Song, crate::device_songs::Quality)>) {
    let mut lower = Vec::new();
    for song in copies {
        let path = Path::new(&song.path);
        if !path.exists() {
            continue;
        }
        if replace_lower {
            if let Some(q) = crate::device_songs::file_quality(path).filter(|q| crate::device_songs::better(expected, q.score)) {
                lower.push((song, q));
                continue;
            }
        }
        if skip {
            return (Some(song), Vec::new());
        }
    }
    (None, lower)
}

/// The same file (Windows paths ignore case and slash direction).
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

/// The old file an "Upgrade old songs" download replaces, with its quality.
async fn planned_copy(path: String) -> Vec<(crate::device_songs::Song, crate::device_songs::Quality)> {
    tokio::task::spawn_blocking(move || {
        let q = crate::device_songs::file_quality(Path::new(&path))
            .unwrap_or(crate::device_songs::Quality { score: 0, label: "old file".into() });
        vec![(crate::device_songs::Song { path, ..Default::default() }, q)]
    })
    .await
    .unwrap_or_default()
}

/// Everything one track/video needs beyond the Tidal item itself.
#[derive(Clone, Default)]
struct ItemMeta {
    date: String,
    album_artist: String,
    credits: Vec<CreditsEntry>,
    cover: Option<Arc<CoverCache>>,
    album_review: String,
    /// A playlist video with no matching song: keep only its sound.
    audio_only: bool,
}

struct CoverCache {
    url: String,
    data: OnceCell<Option<Vec<u8>>>,
}

pub fn cover_url(uid: &str, size: u32) -> String {
    let size = size.clamp(80, 1280);
    format!("https://resources.tidal.com/images/{}/{size}x{size}.jpg", uid.replace('-', "/"))
}

struct Plan {
    media: Media,
    rel: String,
    meta: ItemMeta,
}

pub struct Engine {
    pub api: TidalApi,
    pub http: reqwest::Client,
    pub cfg: TiddlConfig,
    pub reporter: Arc<dyn Reporter>,
    pub job: Job,
    /// tiddl `--videos`: none / only / allow
    videos_filter: String,
    atmos_filter: String,
    counters: Counters,
}

impl Engine {
    pub fn new(api: TidalApi, http: reqwest::Client, cfg: TiddlConfig, reporter: Arc<dyn Reporter>, job: Job) -> Self {
        let videos_filter = if matches!(job.kind.as_str(), "video" | "artist_videos" | "favorite_videos") {
            "only".to_string()
        } else {
            cfg.download.videos_filter.clone()
        };
        let atmos_filter = job.atmos_filter.clone().unwrap_or_else(|| cfg.download.atmos_filter.clone());
        // Rate-limit pauses show in this download's console.
        let r = reporter.clone();
        let api = api.with_notice(Arc::new(move |line| r.log(line)));
        Self { api, http, cfg, reporter, job, videos_filter, atmos_filter, counters: Counters::default() }
    }

    fn log(&self, s: impl Into<String>) {
        self.reporter.log(s.into());
    }

    fn template_quality(&self, media: &Media) -> String {
        match media {
            Media::Track(t) => {
                let q = self.job.quality.as_str();
                let q = if q == "max" && !t.media_metadata.tags.iter().any(|x| x == "HIRES_LOSSLESS") { "high" } else { q };
                q.to_uppercase()
            }
            Media::Video(_) => self.cfg.download.video_quality.to_uppercase(),
        }
    }

    pub async fn run(self: Arc<Self>) -> Result<Outcome> {
        self.api.auth.ensure_fresh(600).await?;
        let id = self.job.id.clone();
        let res = match self.job.kind.as_str() {
            "track" => self.clone().do_track(&id).await,
            "video" => self.clone().do_video(&id).await,
            "album" => self.clone().do_album(&id).await,
            "playlist" => self.clone().do_playlist(&id).await,
            "mix" => self.clone().do_mix(&id).await,
            "artist" | "artist_videos" => self.clone().do_artist(&id).await,
            "favorite_tracks" => self.clone().do_favorite_tracks().await,
            "favorite_videos" | "favorite_playlists" | "favorite_artists" => self.clone().do_favorites().await,
            other => Err(anyhow!("Unsupported item type: {other}")),
        };
        if let Err(e) = &res {
            self.note_error(e);
        }
        let c = &self.counters;
        let outcome = Outcome {
            downloaded: c.downloaded.load(Ordering::Relaxed),
            existing: c.existing.load(Ordering::Relaxed),
            failed: c.failed.load(Ordering::Relaxed),
            network_error: c.network.load(Ordering::Relaxed),
            rate_limited: c.rate_limited.load(Ordering::Relaxed),
        };
        self.log(format!(
            "Total downloads: {} downloaded, {} already existing, {} failed",
            outcome.downloaded, outcome.existing, outcome.failed
        ));
        res.map(|_| outcome)
    }

    fn note_error(&self, e: &anyhow::Error) {
        if let Some(api) = e.downcast_ref::<ApiError>() {
            if matches!(api, ApiError::RateLimited) {
                self.counters.rate_limited.store(true, Ordering::Relaxed);
            }
            if api.is_network() {
                self.counters.network.store(true, Ordering::Relaxed);
            }
        } else if let Some(re) = e.downcast_ref::<reqwest::Error>() {
            if re.is_timeout() || re.is_connect() || re.is_request() || re.is_body() {
                self.counters.network.store(true, Ordering::Relaxed);
            }
        }
    }

    fn cover_for(&self, uid: Option<&str>, size: u32) -> Option<Arc<CoverCache>> {
        uid.filter(|u| !u.is_empty()).map(|u| Arc::new(CoverCache { url: cover_url(u, size), data: OnceCell::new() }))
    }

    async fn cover_bytes(&self, c: &CoverCache) -> Option<Vec<u8>> {
        c.data
            .get_or_init(|| async {
                match self.http.get(&c.url).send().await.and_then(|r| r.error_for_status()) {
                    Ok(r) => r.bytes().await.ok().map(|b| b.to_vec()),
                    Err(e) => {
                        self.log(format!("⚠️ Could not download cover {}: {e}", c.url));
                        None
                    }
                }
            })
            .await
            .clone()
    }

    async fn save_cover_file(&self, c: &CoverCache, rel: &str) {
        let path = self.job.out_dir.join(format!("{rel}.jpg"));
        if path.exists() {
            return;
        }
        if let Some(data) = self.cover_bytes(c).await {
            if let Some(dir) = path.parent() {
                let _ = tokio::fs::create_dir_all(dir).await;
            }
            if let Err(e) = tokio::fs::write(&path, data).await {
                self.log(format!("⚠️ Could not save cover {}: {e}", path.display()));
            }
        }
    }

    fn format(&self, template: &str, ctx: &Context) -> Option<String> {
        match template::format_path(template, ctx) {
            Ok(p) => Some(p),
            Err(e) => {
                self.log(format!("❌ Wrong template: {e} (template: {template})"));
                None
            }
        }
    }

    /// Download planned items `threads_count` at a time, keeping their order.
    async fn run_plans(self: &Arc<Self>, plans: Vec<Plan>) -> Vec<(Option<PathBuf>, Media)> {
        self.counters.total.fetch_add(plans.len() as u32, Ordering::Relaxed);
        self.report_progress();
        let threads = self.cfg.download.threads_count.max(1);
        fstream::iter(plans.into_iter().map(|p| {
            let me = self.clone();
            async move {
                let media = p.media.clone();
                let path = me.handle_item(p).await;
                me.counters.done.fetch_add(1, Ordering::Relaxed);
                me.report_progress();
                (path, media)
            }
        }))
        .buffered(threads)
        .collect()
        .await
    }

    fn report_progress(&self) {
        let done = self.counters.done.load(Ordering::Relaxed);
        let total = self.counters.total.load(Ordering::Relaxed);
        self.reporter.progress(done, total);
    }

    async fn handle_item(self: &Arc<Self>, plan: Plan) -> Option<PathBuf> {
        let title = plan.media.title().to_string();
        let result = match &plan.media {
            Media::Track(t) => self.download_track(t, &plan.rel).await,
            Media::Video(v) => self.download_video(v, &plan.rel, plan.meta.audio_only).await,
        };
        let (path, downloaded) = match result {
            Ok(Some(r)) => r,
            Ok(None) => return None,
            Err(e) => {
                self.note_error(&e);
                self.counters.failed.fetch_add(1, Ordering::Relaxed);
                self.log(format!("❌ Error {title}: {e:#}"));
                return None;
            }
        };
        if self.cfg.metadata.enable && (downloaded || self.cfg.download.rewrite_metadata) {
            if let Err(e) = self.tag_item(&plan, &path).await {
                self.log(format!("⚠️ Could not write tags for {title}: {e:#}"));
            }
        }
        if self.cfg.download.update_mtime {
            let p = path.clone();
            let _ = tokio::task::spawn_blocking(move || {
                std::fs::File::options().write(true).open(&p).and_then(|f| f.set_modified(std::time::SystemTime::now()))
            })
            .await;
        }
        Some(path)
    }

    async fn tag_item(&self, plan: &Plan, path: &Path) -> Result<()> {
        match &plan.media {
            Media::Track(t) => {
                let mut lyrics = String::new();
                if self.cfg.metadata.lyrics || self.cfg.download.write_lrc_file {
                    match self.api.lyrics(t.id).await {
                        Ok(l) => lyrics = l.subtitles.filter(|s| !s.trim().is_empty()).or(l.lyrics).unwrap_or_default(),
                        Err(e) => tracing::debug!("no lyrics for {}: {e}", t.id),
                    }
                }
                if self.cfg.download.write_lrc_file && !lyrics.trim().is_empty() {
                    let lrc = path.with_extension("lrc");
                    if let Err(e) = tokio::fs::write(&lrc, &lyrics).await {
                        self.log(format!("⚠️ Could not write {}: {e}", lrc.display()));
                    }
                }
                let cover = match (&plan.meta.cover, self.cfg.metadata.cover) {
                    (Some(c), true) => self.cover_bytes(c).await,
                    (None, true) => match t.album.cover.as_deref() {
                        Some(uid) if !uid.is_empty() => {
                            let c = CoverCache { url: cover_url(uid, 1280), data: OnceCell::new() };
                            self.cover_bytes(&c).await
                        }
                        _ => None,
                    },
                    _ => None,
                };
                let mut meta = tags::TrackMeta::from_track(t);
                meta.album_artist = plan.meta.album_artist.clone();
                meta.date = plan.meta.date.clone();
                meta.credits = plan.meta.credits.clone();
                meta.comment = plan.meta.album_review.clone();
                meta.cover = cover;
                if self.cfg.metadata.lyrics && !lyrics.is_empty() {
                    meta.lyrics = Some(lyrics);
                }
                let p = path.to_path_buf();
                tokio::task::spawn_blocking(move || tags::write_track_tags(&p, &meta)).await??;
            }
            Media::Video(v) => {
                let p = path.to_path_buf();
                if path.extension().is_some_and(|e| e == "mp4") {
                    let v = v.clone();
                    tokio::task::spawn_blocking(move || tags::write_video_tags(&p, &v)).await??;
                } else if path.extension().is_some_and(|e| e == "m4a") {
                    // The sound of a music video, tagged like a song.
                    let mut artists: Vec<String> = v.artists.iter().map(|a| a.name.trim().to_string()).collect();
                    if artists.is_empty() {
                        artists.extend(v.artist.iter().map(|a| a.name.clone()));
                    }
                    let meta = tags::TrackMeta {
                        title: song_match::song_title(&v.title),
                        album_artist: v.artist.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
                        album_title: v.album.as_ref().and_then(|a| a.title.clone()).unwrap_or_default(),
                        artists,
                        date: date_only(v.stream_start_date.as_deref()),
                        track_number: v.track_number,
                        disc_number: v.volume_number,
                        ..Default::default()
                    };
                    tokio::task::spawn_blocking(move || tags::write_track_tags(&p, &meta)).await??;
                }
            }
        }
        Ok(())
    }

    fn resolve(&self, base: &Path, rel: &str) -> PathBuf {
        if self.cfg.download.match_existing_path_case {
            resolve_existing_case(base, rel)
        } else {
            base.join(rel)
        }
    }

    /// A file this download already finished before it was paused or Tidepool
    /// was closed (it is still in the item's temporary folder).
    async fn finished_earlier(&self, rel: &str, exts: &[&str]) -> Option<PathBuf> {
        for ext in exts {
            let p = self.resolve(&self.job.out_dir, &format!("{rel}{ext}"));
            if !p.is_file() {
                continue;
            }
            // An .m4a left before its FLAC was extracted: finish that step now.
            if *ext == ".m4a" {
                let q = p.clone();
                if let Ok(Ok(done)) = tokio::task::spawn_blocking(move || flac::finalize_audio_file(&q)).await {
                    return Some(done);
                }
            }
            return Some(p);
        }
        None
    }

    /// Returns (path, was_downloaded) or None when skipped.
    async fn download_track(&self, t: &Track, rel: &str) -> Result<Option<(PathBuf, bool)>> {
        if !t.allow_streaming {
            let artist = crate::tidal::models::main_artist(&t.artist, &t.artists).map(|a| a.name.as_str()).unwrap_or("?");
            self.log(format!(
                "🚫 Can't stream '{}' by {artist}: Tidal doesn't play it for your account or country (greyed out in Tidal's apps). Track {}",
                t.title, t.id
            ));
            return Ok(None);
        }
        // "Upgrade old songs": the old file this download replaces.
        let planned = crate::upgrade::planned(t.id);
        if let Some(p) = self.finished_earlier(rel, &[".flac", ".m4a"]).await {
            self.counters.downloaded.fetch_add(1, Ordering::Relaxed);
            self.log(format!("⏭️ Already downloaded {} → {}", t.title, display_rel(&self.job.out_dir, &p)));
            if let Some(old) = planned {
                let copies = planned_copy(old).await;
                self.set_aside_lower_copies(t, &p, copies).await;
            }
            return Ok(Some((p, true)));
        }
        let quality = tidal_track_quality(&self.job.quality);
        let predicted =
            if FLAC_QUALITIES.contains(&quality) && FLAC_QUALITIES.contains(&t.audio_quality.as_str()) { ".flac" } else { ".m4a" };
        let existing = self.resolve(&self.cfg.download.scan_path(), &format!("{rel}{predicted}"));
        let mut verb = "Downloaded";
        // "Upgrade old songs" for a file at this very path (16-bit FLAC to
        // 24-bit): download it anyway; the old one is moved aside after.
        let upgrading_in_place = planned.as_deref().is_some_and(|p| same_path(Path::new(p), &existing));
        if upgrading_in_place {
            verb = "Upgraded";
        } else if existing.exists() {
            if self.cfg.download.skip_existing {
                self.counters.existing.fetch_add(1, Ordering::Relaxed);
                self.log(format!("⏭️ Exists {} → {}", t.title, existing.display()));
                if let Some(old) = planned {
                    let copies = planned_copy(old).await;
                    self.set_aside_lower_copies(t, &existing, copies).await;
                }
                return Ok(Some((existing, false)));
            }
            verb = "Overwrote";
        } else if self.videos_filter == "only" {
            self.log(format!("Skipping '{}' due to video filter set to 'only'", t.title));
            return Ok(None);
        }
        // Copies elsewhere on the phone: skip, or download a better version
        // and set the lower-quality copies aside afterwards.
        let mut replace: Vec<(crate::device_songs::Song, crate::device_songs::Quality)> = Vec::new();
        if let Some(old) = planned.clone() {
            replace = planned_copy(old).await;
        } else if self.cfg.download.skip_existing {
            if let Some(idx) = crate::device_songs::current() {
                let copies: Vec<crate::device_songs::Song> = idx.find_all(t).into_iter().cloned().collect();
                let expected = expected_score(quality, t);
                let (skip, replace_lower) = (idx.skip, idx.replace_lower);
                let (keep, lower) = tokio::task::spawn_blocking(move || sort_copies(copies, expected, skip, replace_lower)).await?;
                if let Some(song) = keep {
                    self.counters.existing.fetch_add(1, Ordering::Relaxed);
                    self.log(format!("⏭️ Already on this phone: {} → {}", t.title, song.path));
                    return Ok(None);
                }
                replace = lower;
            }
        }

        // tiddl skipped tracks that have an Atmos mix when the filter is "none";
        // asking for stereo downloads them in stereo instead.
        // Max quality needs the hi-res client, which gets no Dolby Atmos: use
        // it unless this track should come in Atmos (tiddl#427 / Tidarr#877).
        let has_atmos = t.media_metadata.tags.iter().any(|x| x == "DOLBY_ATMOS");
        let wants_atmos = match self.atmos_filter.as_str() {
            "none" => false,
            "only" => true,
            _ => has_atmos,
        };
        let hires = quality == "HI_RES_LOSSLESS" && !wants_atmos && self.api.auth.hires_worth_trying();
        if quality == "HI_RES_LOSSLESS" {
            if let Some(p) = pacing::Pacing::from_setting(&self.cfg.download.max_pacing) {
                pacing::wait_turn(p, |secs, songs| {
                    self.log(format!("⏸️ Taking a {secs} s break after {songs} songs, so Tidal doesn't flag the account"))
                })
                .await;
            }
        }
        let stream = self.api.track_stream(t.id, quality, self.atmos_filter == "none", hires).await?;
        let atmos = stream.audio_mode == "DOLBY_ATMOS";
        if (self.atmos_filter == "none" && atmos) || (self.atmos_filter == "only" && !atmos) {
            self.log(format!("Skipping {} due to Dolby Atmos filter '{}'", t.title, self.atmos_filter));
            return Ok(None);
        }
        let urls = stream::parse_track_stream(&stream)?;
        let lossless = FLAC_QUALITIES.contains(&stream.audio_quality.as_str()) && stream.audio_mode == "STEREO";
        let ext = if lossless { urls.extension } else { ".m4a" };
        let desc = if lossless {
            format!("{}-bit, {:.1} kHz", stream.bit_depth.unwrap_or(16), stream.sample_rate.unwrap_or(44100) as f64 / 1000.0)
        } else if atmos {
            "Dolby Atmos".into()
        } else if stream.audio_quality == "LOW" {
            "96 kbps".into()
        } else {
            "320 kbps".into()
        };
        let target = self.resolve(&self.job.out_dir, &format!("{rel}{ext}"));
        self.fetch_to_file(&urls.urls, &target).await?;
        let mut final_path = target.clone();
        if lossless {
            let p = target.clone();
            match tokio::task::spawn_blocking(move || flac::finalize_audio_file(&p)).await? {
                Ok(p) => final_path = p,
                Err(e) => match ffmpeg_extract_flac(&target).await {
                    Ok(p) => final_path = p,
                    Err(e2) => {
                        self.log(format!("⚠️ Kept {} as downloaded: {e}; ffmpeg fallback: {e2}", target.display()));
                    }
                },
            }
        }
        self.counters.downloaded.fetch_add(1, Ordering::Relaxed);
        self.log(format!("✅ {verb} {} [{desc}] → {}", t.title, display_rel(&self.job.out_dir, &final_path)));
        if !replace.is_empty() {
            self.set_aside_lower_copies(t, &final_path, replace).await;
        }
        Ok(Some((final_path, true)))
    }

    /// After a download that a lower-quality copy on the phone was waiting
    /// for: move each such copy to "Tidepool replaced" if the new file is
    /// really better.
    async fn set_aside_lower_copies(
        &self,
        t: &Track,
        new_file: &Path,
        copies: Vec<(crate::device_songs::Song, crate::device_songs::Quality)>,
    ) {
        let p = new_file.to_path_buf();
        let new_q = tokio::task::spawn_blocking(move || crate::device_songs::file_quality(&p)).await.ok().flatten();
        let planned = crate::upgrade::planned(t.id);
        for (song, q) in copies {
            let old = PathBuf::from(&song.path);
            let is_planned = planned.as_deref() == Some(song.path.as_str());
            if !old.exists() {
                if is_planned {
                    crate::upgrade::finished(t.id, "replaced", None); // already gone
                }
                continue;
            }
            let better = if is_planned { crate::device_songs::better_upgrade } else { crate::device_songs::better };
            if !new_q.as_ref().is_some_and(|n| better(n.score, q.score)) {
                self.log(format!("ℹ️ Kept {} ({}): the download isn't better", song.path, q.label));
                if is_planned {
                    crate::upgrade::finished(t.id, "kept", None);
                }
                continue;
            }
            let title = t.title.clone();
            // On a PC the old file goes next to the library, not into it.
            let library = crate::device_songs::current().is_none().then(|| self.cfg.download.scan_path());
            let result = tokio::task::spawn_blocking(move || crate::device_songs::set_aside_in(&old, &title, library.as_deref()))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            match result {
                Ok(moved) => {
                    self.log(format!("♻️ Replaced {} ({}) · old file moved to {}", song.path, q.label, moved.display()));
                    if is_planned {
                        crate::upgrade::finished(t.id, "replaced", Some(moved.display().to_string()));
                    }
                }
                Err(e) => {
                    self.log(format!("⚠️ Couldn't move the old copy {}: {e}", song.path));
                    if is_planned {
                        crate::upgrade::finished(t.id, "failed", None);
                    }
                }
            }
        }
    }

    async fn download_video(&self, v: &Video, rel: &str, audio_only: bool) -> Result<Option<(PathBuf, bool)>> {
        if !v.allow_streaming {
            let artist = crate::tidal::models::main_artist(&v.artist, &v.artists).map(|a| a.name.as_str()).unwrap_or("?");
            self.log(format!(
                "🚫 Can't stream the video '{}' by {artist}: Tidal doesn't play it for your account or country. Video {}",
                v.title, v.id
            ));
            return Ok(None);
        }
        if audio_only {
            return self.download_video_sound(v, rel).await;
        }
        if let Some(p) = self.finished_earlier(rel, &[".mp4", ".ts"]).await {
            self.counters.downloaded.fetch_add(1, Ordering::Relaxed);
            self.log(format!("⏭️ Already downloaded {} → {}", v.title, display_rel(&self.job.out_dir, &p)));
            return Ok(Some((p, true)));
        }
        let existing = self.resolve(&self.cfg.download.scan_path(), &format!("{rel}.mp4"));
        let mut verb = "Downloaded";
        if existing.exists() {
            if self.cfg.download.skip_existing {
                self.counters.existing.fetch_add(1, Ordering::Relaxed);
                self.log(format!("⏭️ Exists {} → {}", v.title, existing.display()));
                return Ok(Some((existing, false)));
            }
            verb = "Overwrote";
        } else if matches!(self.videos_filter.as_str(), "none" | "audio") {
            self.log(format!("Skipping '{}' due to video filter set to '{}'", v.title, self.videos_filter));
            return Ok(None);
        }
        let stream = self.api.video_stream(v.id, tidal_video_quality(&self.cfg.download.video_quality)).await?;
        let urls = stream::video_segment_urls(&self.http, &stream).await?;
        let ts = self.resolve(&self.job.out_dir, &format!("{rel}.ts"));
        self.fetch_to_file(&urls, &ts).await?;
        let final_path = match ffmpeg_remux_mp4(&ts).await {
            Ok(p) => p,
            Err(e) => {
                self.log(format!("⚠️ Kept {} as .ts (put ffmpeg next to Tidepool to get .mp4): {e}", v.title));
                ts
            }
        };
        self.counters.downloaded.fetch_add(1, Ordering::Relaxed);
        self.log(format!("✅ {verb} {} [{}] → {}", v.title, stream.video_quality, display_rel(&self.job.out_dir, &final_path)));
        Ok(Some((final_path, true)))
    }

    /// A playlist's music video that has no matching song on Tidal: save the
    /// video's sound as `.m4a` (needs ffmpeg).
    async fn download_video_sound(&self, v: &Video, rel: &str) -> Result<Option<(PathBuf, bool)>> {
        if let Some(p) = self.finished_earlier(rel, &[".m4a"]).await {
            self.counters.downloaded.fetch_add(1, Ordering::Relaxed);
            self.log(format!("⏭️ Already downloaded {} → {}", v.title, display_rel(&self.job.out_dir, &p)));
            return Ok(Some((p, true)));
        }
        let existing = self.resolve(&self.cfg.download.scan_path(), &format!("{rel}.m4a"));
        if existing.exists() && self.cfg.download.skip_existing {
            self.counters.existing.fetch_add(1, Ordering::Relaxed);
            self.log(format!("⏭️ Exists {} → {}", v.title, existing.display()));
            return Ok(Some((existing, false)));
        }
        if ffmpeg_path().is_none() {
            self.log(format!(
                "⏭️ No song found on Tidal for the video '{}'. Put ffmpeg next to Tidepool to save its sound instead.",
                v.title
            ));
            return Ok(None);
        }
        let stream = self.api.video_stream(v.id, tidal_video_quality(&self.cfg.download.video_quality)).await?;
        let urls = stream::video_segment_urls(&self.http, &stream).await?;
        let ts = self.resolve(&self.job.out_dir, &format!("{rel}.ts"));
        self.fetch_to_file(&urls, &ts).await?;
        let m4a = ffmpeg_extract_audio(&ts).await?;
        self.counters.downloaded.fetch_add(1, Ordering::Relaxed);
        self.log(format!("✅ Downloaded {} [sound of the music video, AAC] → {}", v.title, display_rel(&self.job.out_dir, &m4a)));
        Ok(Some((m4a, true)))
    }

    /// The Tidal song a music video is made for: first on the video's album,
    /// then by searching for its artist and title.
    async fn song_for_video(&self, v: &Video) -> Option<Track> {
        let as_tracks = |items: Vec<RawItem>| -> Vec<Track> {
            items
                .iter()
                .filter_map(|r| match r.media() {
                    Some(Media::Track(t)) => Some(*t),
                    _ => None,
                })
                .collect()
        };
        if let Some(aid) = v.album.as_ref().and_then(|a| a.id) {
            if let Ok(items) = self.api.album_items(&aid.to_string()).await {
                if let Some(t) = song_match::best_match(v, &as_tracks(items)) {
                    return Some(t.clone());
                }
            }
        }
        match self.api.search_tracks(&song_match::search_query(v), 25).await {
            Ok(tracks) => song_match::best_match(v, &tracks).cloned(),
            Err(e) => {
                self.log(format!("⚠️ Could not search Tidal for the song of '{}': {e:#}", v.title));
                None
            }
        }
    }

    /// A track Tidal no longer streams (greyed out in Tidal's apps): the same
    /// song from a release it does stream, if there is one.
    async fn playable(&self, t: Track) -> Track {
        if t.allow_streaming {
            return t;
        }
        match self.api.search_tracks(&song_match::track_query(&t), 25).await {
            Ok(found) => match song_match::same_song(&t, &found) {
                Some(r) => {
                    self.log(format!(
                        "🔁 Tidal no longer streams '{}' from '{}': downloading it from '{}' instead",
                        t.title, t.album.title, r.album.title
                    ));
                    r.clone()
                }
                None => {
                    self.log(format!("🔎 Looked on Tidal for another release of '{}' that it still plays: none found", t.title));
                    t
                }
            },
            Err(e) => {
                self.log(format!("⚠️ Could not search Tidal for another release of '{}': {e:#}", t.title));
                t
            }
        }
    }

    /// Download URLs in order into one file (via a `.part` file), retrying
    /// the whole file up to 3 times on network errors.
    async fn fetch_to_file(&self, urls: &[String], target: &Path) -> Result<()> {
        if let Some(dir) = target.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let part = PathBuf::from(format!("{}.part", target.display()));
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.fetch_once(urls, &part).await {
                Ok(()) => break,
                Err(e) => {
                    let retriable = match e.downcast_ref::<reqwest::Error>() {
                        Some(re) => re.status().is_none_or(|s| s.is_server_error()),
                        None => false,
                    };
                    if retriable && attempt < 3 {
                        tracing::warn!("download failed ({e}), retrying");
                        tokio::time::sleep(std::time::Duration::from_secs(2 * attempt)).await;
                        continue;
                    }
                    let _ = tokio::fs::remove_file(&part).await;
                    if let Some(re) = e.downcast_ref::<reqwest::Error>() {
                        if re.status().map(|s| s.as_u16()) == Some(429) {
                            return Err(ApiError::RateLimited.into());
                        }
                        if re.status().is_none() {
                            return Err(ApiError::Network(re.to_string()).into());
                        }
                    }
                    return Err(e);
                }
            }
        }
        tokio::fs::rename(&part, target).await?;
        Ok(())
    }

    async fn fetch_once(&self, urls: &[String], part: &Path) -> Result<()> {
        let mut file = tokio::io::BufWriter::with_capacity(1 << 20, tokio::fs::File::create(part).await?);
        if let [url] = urls {
            // One file: stream it to disk.
            let res = self.http.get(url).send().await?.error_for_status()?;
            let mut body = res.bytes_stream();
            while let Some(chunk) = body.next().await {
                file.write_all(&chunk?).await?;
            }
        } else {
            // Segments (hi-res DASH, videos): a few requests in flight, written
            // in order, so each segment doesn't wait a full round trip. This
            // matters most on phones and Wi-Fi, where round trips are slow.
            let http = self.http.clone();
            let mut segments = fstream::iter(urls.to_vec())
                .map(move |url| {
                    let http = http.clone();
                    async move { http.get(url).send().await?.error_for_status()?.bytes().await }
                })
                .buffered(SEGMENTS_IN_FLIGHT);
            while let Some(segment) = segments.next().await {
                file.write_all(&segment?).await?;
            }
        }
        file.flush().await?;
        Ok(())
    }

    // ---- resources -------------------------------------------------------

    async fn do_track(self: Arc<Self>, id: &str) -> Result<()> {
        let track = self.api.track(id).await?;
        let track = self.playable(track).await;
        let album = self.api.album(&track.album.id.to_string()).await?;
        let media = Media::Track(Box::new(track.clone()));
        let q = self.template_quality(&media);
        let ctx = Context::new().with_item(&media, &q).with_album(Some(&album), &q);
        let save_cover = self.cfg.cover.save && self.cfg.cover.allowed.iter().any(|a| a == "track");
        let cover = if self.cfg.metadata.cover || save_cover { self.cover_for(album.cover.as_deref(), self.cfg.cover.size) } else { None };
        let Some(rel) = self.format(self.cfg.templates.track(), &ctx) else { return Ok(()) };
        let meta = ItemMeta {
            date: date_only(album.release_date.as_deref()),
            album_artist: album.artist.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            cover: cover.clone(),
            ..Default::default()
        };
        self.run_plans(vec![Plan { media, rel, meta }]).await;
        if save_cover && !self.cfg.cover.templates.track.is_empty() {
            if let (Some(c), Some(rel)) = (cover, self.format(&self.cfg.cover.templates.track, &ctx)) {
                self.save_cover_file(&c, &rel).await;
            }
        }
        Ok(())
    }

    async fn do_video(self: Arc<Self>, id: &str) -> Result<()> {
        let video = self.api.video(id).await?;
        let template = self.cfg.templates.video().to_string();
        let album = match video.album.as_ref().and_then(|a| a.id) {
            Some(aid) if template.contains("{album") => Some(self.api.album(&aid.to_string()).await?),
            _ => None,
        };
        let media = Media::Video(Box::new(video));
        let q = self.template_quality(&media);
        let ctx = Context::new().with_item(&media, &q).with_album(album.as_ref(), &q);
        let Some(rel) = self.format(&template, &ctx) else { return Ok(()) };
        self.run_plans(vec![Plan { media, rel, meta: ItemMeta::default() }]).await;
        Ok(())
    }

    async fn do_album(self: Arc<Self>, id: &str) -> Result<()> {
        let album = self.api.album(id).await?;
        self.download_album(album).await
    }

    async fn download_album(self: &Arc<Self>, album: Album) -> Result<()> {
        let save_cover = self.cfg.cover.save && self.cfg.cover.allowed.iter().any(|a| a == "album");
        let cover = if self.cfg.metadata.cover || save_cover { self.cover_for(album.cover.as_deref(), self.cfg.cover.size) } else { None };
        let review = if self.cfg.metadata.album_review {
            self.api.album_review(&album.id.to_string()).await.map(|r| r.normalized_text()).unwrap_or_default()
        } else {
            String::new()
        };
        let items = self.api.album_items_credits(&album.id.to_string()).await?;
        let base_meta = ItemMeta {
            date: date_only(album.release_date.as_deref()),
            album_artist: album.artist.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            cover: cover.clone(),
            album_review: review,
            credits: vec![],
            audio_only: false,
        };
        let mut plans = vec![];
        for raw in items {
            let Some(media) = raw.media() else { continue };
            let q = self.template_quality(&media);
            let ctx = Context::new().with_item(&media, &q).with_album(Some(&album), &q);
            let Some(rel) = self.format(self.cfg.templates.album(), &ctx) else { continue };
            let mut meta = base_meta.clone();
            meta.credits = raw.credits.clone();
            plans.push(Plan { media, rel, meta });
        }
        let results = self.run_plans(plans).await;
        if self.m3u_allowed("album") && !self.cfg.m3u.templates.album.is_empty() {
            let ctx = Context::new().with_album(Some(&album), "").with_value("type", Val::Str("album".into()));
            if let Some(rel) = self.format(&self.cfg.m3u.templates.album, &ctx) {
                self.write_m3u(&rel, &results).await;
            }
        }
        if save_cover && !self.cfg.cover.templates.album.is_empty() {
            let ctx = Context::new().with_album(Some(&album), "");
            if let (Some(c), Some(rel)) = (cover, self.format(&self.cfg.cover.templates.album, &ctx)) {
                self.save_cover_file(&c, &rel).await;
            }
        }
        Ok(())
    }

    /// Playlists and mixes share one path: items with playlist template fields.
    async fn download_list(self: &Arc<Self>, playlist: &Playlist, items: Vec<RawItem>, template: &str, m3u_kind: &str) -> Result<()> {
        let mut plans = vec![];
        let mut albums: std::collections::HashMap<u64, Album> = Default::default();
        let medias: Vec<(usize, Media)> = items.iter().enumerate().filter_map(|(i, raw)| raw.media().map(|m| (i, m))).collect();
        // Songs already in the list, so a video's song isn't downloaded twice.
        let mut songs: std::collections::HashSet<u64> = medias
            .iter()
            .filter_map(|(_, m)| match m {
                Media::Track(t) => Some(t.id),
                _ => None,
            })
            .collect();
        let mut audio_paths: std::collections::HashSet<String> = Default::default();
        for (i, mut media) in medias {
            if let Media::Track(t) = media {
                let orig = t.id;
                let t = self.playable(*t).await;
                if t.id != orig && !songs.insert(t.id) {
                    self.log(format!("⏭️ '{}' is already in this list", t.title));
                    continue;
                }
                media = Media::Track(Box::new(t));
            }
            let mut audio_only = false;
            if let (Media::Video(v), "audio") = (&media, self.videos_filter.as_str()) {
                match self.song_for_video(v).await {
                    Some(t) if !songs.insert(t.id) => {
                        self.log(format!("⏭️ '{}' is a music video and its song is already in this list", v.title));
                        continue;
                    }
                    Some(t) => {
                        self.log(format!(
                            "🎵 '{}' is a music video: downloading the song '{}' ({}) instead",
                            v.title, t.title, t.album.title
                        ));
                        media = Media::Track(Box::new(t));
                    }
                    None if v.allow_streaming => audio_only = true,
                    None => {}
                }
            }
            let album = match &media {
                Media::Track(t) if template.contains("{album") => {
                    if let std::collections::hash_map::Entry::Vacant(slot) = albums.entry(t.album.id) {
                        match self.api.album(&t.album.id.to_string()).await {
                            Ok(a) => {
                                slot.insert(a);
                            }
                            Err(e) => self.log(format!("⚠️ Album {} for {}: {e}", t.album.id, t.title)),
                        }
                    }
                    albums.get(&t.album.id).cloned()
                }
                _ => None,
            };
            let q = self.template_quality(&media);
            let ctx = Context::new()
                .with_item(&media, &q)
                .with_album(album.as_ref(), &q)
                .with_playlist(playlist, (i + 1) as u32)
                .with_value("mix_id", Val::Str(playlist.uuid.clone()));
            let Some(rel) = self.format(template, &ctx) else { continue };
            // Two songs that would land in the same file (say a song and the
            // song of its video under a different id): download it once.
            if (matches!(media, Media::Track(_)) || audio_only) && !audio_paths.insert(rel.to_lowercase()) {
                self.log(format!("⏭️ '{}' is already in this list → {rel}", media.title()));
                continue;
            }
            let meta = match &album {
                Some(a) => ItemMeta {
                    date: date_only(a.release_date.as_deref()),
                    album_artist: a.artist.as_ref().map(|x| x.name.clone()).unwrap_or_default(),
                    audio_only,
                    ..Default::default()
                },
                None => ItemMeta { audio_only, ..Default::default() },
            };
            plans.push(Plan { media, rel, meta });
        }
        let results = self.run_plans(plans).await;
        if self.m3u_allowed(m3u_kind) {
            let tpl = if m3u_kind == "mix" && !self.cfg.m3u.templates.mix.is_empty() {
                self.cfg.m3u.templates.mix.clone()
            } else {
                self.cfg.m3u.templates.playlist.clone()
            };
            if !tpl.is_empty() {
                let ctx = Context::new()
                    .with_playlist(playlist, 0)
                    .with_value("type", Val::Str("playlist".into()))
                    .with_value("mix_id", Val::Str(playlist.uuid.clone()));
                if let Some(rel) = self.format(&tpl, &ctx) {
                    self.write_m3u(&rel, &results).await;
                }
            }
        }
        Ok(())
    }

    async fn do_playlist(self: Arc<Self>, id: &str) -> Result<()> {
        let playlist = self.api.playlist(id).await?;
        let items = self.api.playlist_items(id).await?;
        let template = self.cfg.templates.playlist().to_string();
        self.download_list(&playlist, items, &template, "playlist").await?;
        let save = self.cfg.cover.save && self.cfg.cover.allowed.iter().any(|a| a == "playlist");
        if save && !self.cfg.cover.templates.playlist.is_empty() {
            let ctx = Context::new().with_playlist(&playlist, 0);
            let uid = playlist.square_image.as_deref().or(playlist.image.as_deref());
            if let (Some(c), Some(rel)) =
                (self.cover_for(uid, self.cfg.cover.size.min(1080)), self.format(&self.cfg.cover.templates.playlist, &ctx))
            {
                self.save_cover_file(&c, &rel).await;
            }
        }
        Ok(())
    }

    /// Tidarr turns a mix into a temporary playlist; we read the mix directly
    /// and give it the same playlist fields (title = mix name).
    async fn do_mix(self: Arc<Self>, id: &str) -> Result<()> {
        let items = self.api.mix_items(id).await?;
        let now = chrono::Utc::now().to_rfc3339();
        let playlist = Playlist {
            uuid: id.to_string(),
            title: if self.job.title.is_empty() { format!("Mix {id}") } else { self.job.title.clone() },
            created: Some(now.clone()),
            last_updated: Some(now),
            ..Default::default()
        };
        let template = self.cfg.templates.mix().to_string();
        // Tidarr's mix playlists are saved with the playlist m3u settings.
        let kind = if self.m3u_allowed("mix") { "mix" } else { "playlist" };
        self.download_list(&playlist, items, &template, kind).await
    }

    async fn do_artist(self: Arc<Self>, id: &str) -> Result<()> {
        if matches!(self.videos_filter.as_str(), "allow" | "only") {
            let videos = self.api.artist_videos(id).await?;
            let template = self.cfg.templates.video().to_string();
            let mut plans = vec![];
            for v in videos {
                let album = match v.album.as_ref().and_then(|a| a.id) {
                    Some(aid) if template.contains("{album") => self.api.album(&aid.to_string()).await.ok(),
                    _ => None,
                };
                let media = Media::Video(Box::new(v));
                let q = self.template_quality(&media);
                let ctx = Context::new().with_item(&media, &q).with_album(album.as_ref(), &q);
                if let Some(rel) = self.format(&template, &ctx) {
                    plans.push(Plan { media, rel, meta: ItemMeta::default() });
                }
            }
            self.run_plans(plans).await;
        }
        if self.videos_filter != "only" {
            let singles = self.cfg.download.singles_filter.as_str();
            let mut albums = vec![];
            if singles != "only" {
                albums.extend(self.api.artist_albums(id, false).await?);
            }
            if singles == "only" || singles == "include" {
                albums.extend(self.api.artist_albums(id, true).await?);
            }
            for album in albums {
                let title = album.title.clone();
                if let Err(e) = self.download_album(album).await {
                    self.note_error(&e);
                    self.log(format!("❌ Error (album {title}): {e:#}"));
                    if self.counters.rate_limited.load(Ordering::Relaxed) {
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }

    async fn do_favorite_tracks(self: Arc<Self>) -> Result<()> {
        let tracks = self.api.favorite_tracks().await?;
        self.log(format!("Loaded {} favorite tracks", tracks.len()));
        let mut plans = vec![];
        let mut albums: std::collections::HashMap<u64, Album> = Default::default();
        let template = self.cfg.templates.track().to_string();
        let mut ids: std::collections::HashSet<u64> = tracks.iter().map(|t| t.id).collect();
        for t in tracks {
            let orig = t.id;
            let t = self.playable(t).await;
            if t.id != orig && !ids.insert(t.id) {
                self.log(format!("⏭️ '{}' is already in your favorites", t.title));
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = albums.entry(t.album.id) {
                if let Ok(a) = self.api.album(&t.album.id.to_string()).await {
                    slot.insert(a);
                }
            }
            let album = albums.get(&t.album.id).cloned();
            let media = Media::Track(Box::new(t));
            let q = self.template_quality(&media);
            let ctx = Context::new().with_item(&media, &q).with_album(album.as_ref(), &q);
            let Some(rel) = self.format(&template, &ctx) else { continue };
            let meta = match &album {
                Some(a) => ItemMeta {
                    date: date_only(a.release_date.as_deref()),
                    album_artist: a.artist.as_ref().map(|x| x.name.clone()).unwrap_or_default(),
                    cover: if self.cfg.metadata.cover { self.cover_for(a.cover.as_deref(), self.cfg.cover.size) } else { None },
                    ..Default::default()
                },
                None => ItemMeta::default(),
            };
            plans.push(Plan { media, rel, meta });
        }
        let results = self.run_plans(plans).await;
        if self.m3u_allowed("playlist") && !self.cfg.m3u.templates.playlist.is_empty() {
            let playlist = Playlist { uuid: "favorites".into(), title: "Favorite tracks".into(), ..Default::default() };
            let ctx = Context::new().with_playlist(&playlist, 0).with_value("type", Val::Str("playlist".into()));
            if let Some(rel) = self.format(&self.cfg.m3u.templates.playlist, &ctx) {
                self.write_m3u(&rel, &results).await;
            }
        }
        Ok(())
    }

    async fn do_favorites(self: Arc<Self>) -> Result<()> {
        let ids = self.api.favorite_ids().await?;
        let (kind, list) = match self.job.kind.as_str() {
            "favorite_videos" => ("video", ids.video),
            "favorite_playlists" => ("playlist", ids.playlist),
            _ => ("artist", ids.artist),
        };
        self.log(format!("Loaded {} favorite {kind}s", list.len()));
        for id in list {
            let r = match kind {
                "video" => self.clone().do_video(&id).await,
                "playlist" => self.clone().do_playlist(&id).await,
                _ => self.clone().do_artist(&id).await,
            };
            if let Err(e) = r {
                self.note_error(&e);
                self.log(format!("❌ Error ({kind} {id}): {e:#}"));
                if self.counters.rate_limited.load(Ordering::Relaxed) {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    fn m3u_allowed(&self, kind: &str) -> bool {
        self.cfg.m3u.save && self.cfg.m3u.allowed.iter().any(|a| a == kind)
    }

    /// Write an m3u next to the downloads. Paths are relative to the m3u file
    /// (or prefixed with `M3U_BASEPATH_FILE` when set, like Tidarr).
    async fn write_m3u(&self, rel: &str, results: &[(Option<PathBuf>, Media)]) {
        let m3u_path = self.job.out_dir.join(format!("{rel}.m3u"));
        let base = std::env::var("M3U_BASEPATH_FILE").ok().map(|b| b.replace('"', "")).filter(|b| !b.is_empty());
        let library = self.cfg.download.download_path();
        let scan = self.cfg.download.scan_path();
        let m3u_dir_depth = Path::new(rel).components().count().saturating_sub(1);
        let mut lines = vec!["#EXTM3U".to_string()];
        for (path, media) in results {
            let (Some(path), Media::Track(t)) = (path, media) else { continue };
            let track_rel = [&self.job.out_dir, &library, &scan]
                .iter()
                .find_map(|root| path.strip_prefix(root).ok())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| path.clone());
            let entry = match &base {
                Some(b) => format!("{}/{}", b.trim_end_matches(['/', '\\']), slash(&track_rel)),
                None => {
                    let mut p = PathBuf::new();
                    for _ in 0..m3u_dir_depth {
                        p.push("..");
                    }
                    p.push(&track_rel);
                    p.to_string_lossy().into_owned()
                }
            };
            let artist = t.artist.as_ref().map(|a| a.name.as_str()).unwrap_or("");
            lines.push(format!("#EXTINF:{},{} - {}", t.duration, artist, t.title));
            lines.push(entry);
        }
        if lines.len() == 1 {
            self.log(format!("⚠️ Can't save '{rel}.m3u', no tracks"));
            return;
        }
        if let Some(dir) = m3u_path.parent() {
            let _ = tokio::fs::create_dir_all(dir).await;
        }
        match tokio::fs::write(&m3u_path, lines.join("\n") + "\n").await {
            Ok(_) => self.log(format!("📝 Saved playlist file {rel}.m3u")),
            Err(e) => self.log(format!("⚠️ Can't save m3u file: {e}")),
        }
    }
}

fn slash(p: &Path) -> String {
    p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn display_rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).map(slash).unwrap_or_else(|_| p.display().to_string())
}

fn date_only(d: Option<&str>) -> String {
    d.and_then(template::parse_date).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// tiddl `resolve_existing_path_case`: reuse the casing of folders that already exist.
pub fn resolve_existing_case(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty() && *p != ".") {
        let found = std::fs::read_dir(&out).ok().and_then(|rd| {
            let mut fallback = None;
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name == part {
                    return Some(name);
                }
                if fallback.is_none() && name.to_lowercase() == part.to_lowercase() {
                    fallback = Some(name);
                }
            }
            fallback
        });
        out.push(found.unwrap_or_else(|| part.to_string()));
    }
    out
}

/// `ffmpeg` next to the executable, else from PATH.
pub fn ffmpeg_path() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        let p = dir.join(name);
        if p.exists() {
            return Some(p);
        }
    }
    let ok = std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    ok.then(|| PathBuf::from("ffmpeg"))
}

async fn run_ffmpeg(args: &[&std::ffi::OsStr]) -> Result<()> {
    let ffmpeg = ffmpeg_path().ok_or_else(|| anyhow!("ffmpeg not found"))?;
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.args(args).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().await?;
    if !out.status.success() {
        return Err(anyhow!("ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("")));
    }
    Ok(())
}

async fn ffmpeg_extract_flac(src: &Path) -> Result<PathBuf> {
    let target = src.with_extension("flac");
    let tmp = src.with_extension("tmp.flac");
    run_ffmpeg(&["-y".as_ref(), "-i".as_ref(), src.as_os_str(), "-c".as_ref(), "copy".as_ref(), tmp.as_os_str()]).await?;
    tokio::fs::rename(&tmp, &target).await?;
    if target != src {
        let _ = tokio::fs::remove_file(src).await;
    }
    Ok(target)
}

/// Keep only the sound of a video (`.ts` → `.m4a`, AAC copied as is).
async fn ffmpeg_extract_audio(src: &Path) -> Result<PathBuf> {
    let target = src.with_extension("m4a");
    let args = ["-y".as_ref(), "-i".as_ref(), src.as_os_str(), "-vn".as_ref(), "-c:a".as_ref(), "copy".as_ref(), target.as_os_str()];
    run_ffmpeg(&args).await?;
    let _ = tokio::fs::remove_file(src).await;
    Ok(target)
}

async fn ffmpeg_remux_mp4(src: &Path) -> Result<PathBuf> {
    let target = src.with_extension("mp4");
    run_ffmpeg(&["-y".as_ref(), "-i".as_ref(), src.as_os_str(), "-c".as_ref(), "copy".as_ref(), target.as_os_str()]).await?;
    let _ = tokio::fs::remove_file(src).await;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_urls() {
        assert_eq!(cover_url("ab-cd-ef", 640), "https://resources.tidal.com/images/ab/cd/ef/640x640.jpg");
        assert!(cover_url("x", 4000).ends_with("1280x1280.jpg"));
    }

    #[test]
    fn existing_case_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("FooBar/Album")).unwrap();
        let p = resolve_existing_case(dir.path(), "foobar/album/01. x");
        assert_eq!(p, dir.path().join("FooBar/Album/01. x"));
    }

    #[tokio::test]
    async fn video_sound_is_extracted() {
        if ffmpeg_path().is_none() {
            eprintln!("ffmpeg not found, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ts = dir.path().join("clip.ts");
        let gen = [
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x90:rate=10:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "-f",
            "mpegts",
        ];
        let mut args: Vec<&std::ffi::OsStr> = gen.iter().map(|s| s.as_ref()).collect();
        args.push(ts.as_os_str());
        run_ffmpeg(&args).await.unwrap();
        let m4a = ffmpeg_extract_audio(&ts).await.unwrap();
        assert!(!ts.exists());
        use lofty::file::{AudioFile, TaggedFileExt};
        let probe = lofty::read_from_path(&m4a).unwrap();
        assert!(probe.properties().duration().as_millis() > 500);
        assert_eq!(probe.file_type(), lofty::file::FileType::Mp4);
        // Tagged like a song.
        let meta = tags::TrackMeta { title: "Cupid".into(), artists: vec!["FIFTY FIFTY".into()], ..Default::default() };
        tags::write_track_tags(&m4a, &meta).unwrap();
    }

    #[test]
    fn dates() {
        assert_eq!(date_only(Some("2019-05-24")), "2019-05-24");
        assert_eq!(date_only(None), "");
    }
}
