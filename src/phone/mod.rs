//! Phone sync: share the library read-only with your phone over Tailscale,
//! and keep track of what each phone has fetched so the UI can show what is
//! still waiting.
//!
//! The share is plain WebDAV, so FolderSync (copies the songs onto the phone
//! for Poweramp) and Symfonium (WebDAV media provider) both work with it. It
//! only answers Tailscale addresses (and this computer), always needs the
//! password, and never changes anything in the library.

pub mod tailscale;
pub mod webdav;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

use crate::config::TiddlConfig;

pub const USERNAME: &str = "tidepool";
const DEFAULT_PORT: u16 = 8485;
const RECENT: usize = 30;

/// Files the phone page counts as songs (and videos).
const MEDIA: &[&str] = &["flac", "m4a", "mp3", "opus", "ogg", "oga", "wav", "aac", "alac", "aif", "aiff", "wma", "mp4", "m4v", "ts", "mkv"];

pub fn is_media(rel: &str) -> bool {
    let ext = rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    MEDIA.contains(&ext.as_str())
}

/// Not shared: hidden files, Windows clutter and half-written downloads.
pub fn is_hidden(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    name.starts_with('.') || l == "desktop.ini" || l == "thumbs.db" || l.ends_with(".part") || l.ends_with(".tmp.flac")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug, Clone)]
pub struct LibFile {
    /// Path inside the library, `/`-separated.
    pub rel: String,
    pub size: u64,
    pub mtime: i64,
}

pub fn mtime(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Every shared file under `root`.
pub fn walk_library(root: &Path) -> Vec<LibFile> {
    fn go(dir: &Path, prefix: &str, out: &mut Vec<LibFile>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_hidden(&name) {
                continue;
            }
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                go(&e.path(), &rel, out);
            } else if meta.is_file() {
                out.push(LibFile { rel, size: meta.len(), mtime: mtime(&meta) });
            }
        }
    }
    let mut out = vec![];
    go(root, "", &mut out);
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Fetched {
    pub at: i64,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Device {
    pub name: String,
    pub ip: String,
    pub os: String,
    /// The app that synced last (FolderSync, Symfonium...).
    pub app: String,
    pub first_seen: i64,
    pub last_seen: i64,
    /// Last time a whole file was fetched.
    pub last_fetch: Option<i64>,
    /// "Mark as up to date": files from before this time count as on the phone.
    pub up_to_date_at: Option<i64>,
    /// Files fetched in full: path → size.
    pub files: HashMap<String, u64>,
    pub recent: Vec<Fetched>,
    pub bytes_sent: u64,
}

impl Device {
    fn has(&self, f: &LibFile) -> bool {
        self.files.get(&f.rel) == Some(&f.size) || self.up_to_date_at.is_some_and(|t| f.mtime <= t)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    enabled: bool,
    password: String,
    devices: BTreeMap<String, Device>,
}

/// A password that is easy to type on a phone: `k7m2-x9qa-4fbn`.
pub fn new_password() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut buf = [0u8; 12];
    SystemRandom::new().fill(&mut buf).expect("system random");
    let chars: Vec<char> = buf.iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect();
    chars.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

/// When the library was read, from where, and what was in it.
type LibrarySnapshot = (Instant, PathBuf, Arc<Vec<LibFile>>);

pub struct Phone {
    file: PathBuf,
    saved: Mutex<Saved>,
    dirty: AtomicBool,
    config: Arc<RwLock<TiddlConfig>>,
    pub port: u16,
    /// Also answer home-network addresses (PHONE_ALLOW_LAN), not only Tailscale.
    allow_lan: bool,
    pub tailscale: tailscale::Cache,
    library: Mutex<Option<LibrarySnapshot>>,
    server: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    server_error: Mutex<Option<String>>,
    /// Count visits from this computer as a device (tests only: opening the
    /// share in a browser here is not a phone).
    track_loopback: AtomicBool,
}

impl Phone {
    pub fn load(file: PathBuf, config: Arc<RwLock<TiddlConfig>>) -> Arc<Self> {
        let saved: Saved = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let port = crate::settings::env("PHONE_PORT").parse().unwrap_or(DEFAULT_PORT);
        Arc::new(Self {
            file,
            saved: Mutex::new(saved),
            dirty: AtomicBool::new(false),
            config,
            port,
            allow_lan: crate::settings::flag("PHONE_ALLOW_LAN"),
            tailscale: tailscale::Cache::default(),
            library: Mutex::new(None),
            server: tokio::sync::Mutex::new(None),
            server_error: Mutex::new(None),
            track_loopback: AtomicBool::new(false),
        })
    }

    /// Start sharing if it was on, and save changes every few seconds.
    pub async fn start(self: &Arc<Self>) {
        if self.saved.lock().unwrap().enabled {
            self.serve().await;
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let Some(p) = me.upgrade() else { break };
                if p.dirty.swap(false, Ordering::SeqCst) {
                    p.save();
                }
            }
        });
    }

    fn save(&self) {
        let text = serde_json::to_string_pretty(&*self.saved.lock().unwrap()).unwrap_or_default();
        if let Err(e) = crate::server::security::write_private(&self.file, &text) {
            tracing::warn!("saving {}: {e}", self.file.display());
        }
    }

    fn change<R>(&self, f: impl FnOnce(&mut Saved) -> R) -> R {
        let r = f(&mut self.saved.lock().unwrap());
        self.dirty.store(true, Ordering::SeqCst);
        r
    }

    pub fn password(&self) -> String {
        self.saved.lock().unwrap().password.clone()
    }

    pub async fn library_root(&self) -> PathBuf {
        self.config.read().await.download.download_path()
    }

    /// Who may connect: Tailscale devices and this computer (plus the home
    /// network with PHONE_ALLOW_LAN).
    pub fn allowed(&self, ip: &IpAddr) -> bool {
        if ip.is_loopback() || tailscale::is_tailscale_ip(ip) {
            return true;
        }
        self.allow_lan
            && match ip {
                IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
                IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
            }
    }

    async fn serve(self: &Arc<Self>) {
        let mut server = self.server.lock().await;
        if server.is_some() {
            return;
        }
        let addr = SocketAddr::from(([0, 0, 0, 0], self.port));
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                *self.server_error.lock().unwrap() = None;
                let app = webdav::router(self.clone());
                *server = Some(tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await {
                        tracing::warn!("phone sync stopped: {e}");
                    }
                }));
                tracing::info!("📱 Sharing your library with your phone on port {}", self.port);
            }
            Err(e) => {
                let msg =
                    format!("Port {} is busy ({e}). Put PHONE_PORT=8486 (or another number) in .env and restart Tidepool.", self.port);
                tracing::warn!("📱 {msg}");
                *self.server_error.lock().unwrap() = Some(msg);
            }
        }
    }

    async fn stop(&self) {
        if let Some(h) = self.server.lock().await.take() {
            h.abort();
            tracing::info!("📱 Stopped sharing your library with your phone");
        }
    }

    pub async fn set_enabled(self: &Arc<Self>, on: bool) {
        self.change(|s| {
            s.enabled = on;
            if on && s.password.is_empty() {
                s.password = new_password();
            }
        });
        self.save();
        if on {
            self.serve().await;
        } else {
            self.stop().await;
        }
    }

    pub fn regenerate_password(&self) {
        self.change(|s| s.password = new_password());
        self.save();
    }

    /// The device behind `ip` (its Tailscale name when known). Returns its key,
    /// or None for this computer itself.
    pub async fn seen(&self, ip: IpAddr, user_agent: &str) -> Option<String> {
        let ts = self.tailscale.get().await;
        let peer = ts.peer_by_ip(&ip).cloned();
        if peer.is_none() && ip.is_loopback() && !self.track_loopback.load(Ordering::SeqCst) {
            return None;
        }
        let key = peer.as_ref().map(|p| p.name.to_lowercase()).filter(|n| !n.is_empty()).unwrap_or_else(|| ip.to_string());
        let app = app_name(user_agent);
        let t = now();
        self.change(|s| {
            let d = s.devices.entry(key.clone()).or_default();
            if d.first_seen == 0 {
                d.first_seen = t;
            }
            d.last_seen = t;
            d.ip = ip.to_string();
            if let Some(p) = &peer {
                d.name = p.name.clone();
                d.os = p.os.clone();
            } else if d.name.is_empty() {
                d.name = ip.to_string();
            }
            if !app.is_empty() {
                d.app = app;
            }
        });
        Some(key)
    }

    /// A whole file went to the phone.
    pub fn fetched(&self, key: &str, rel: &str, size: u64) {
        let t = now();
        self.change(|s| {
            let Some(d) = s.devices.get_mut(key) else { return };
            d.files.insert(rel.to_string(), size);
            d.last_fetch = Some(t);
            d.bytes_sent += size;
            d.recent.retain(|r| r.path != rel);
            d.recent.insert(0, Fetched { at: t, path: rel.to_string() });
            d.recent.truncate(RECENT);
        });
    }

    pub fn mark_up_to_date(&self, key: &str) -> bool {
        let t = now();
        let ok = self.change(|s| s.devices.get_mut(key).map(|d| d.up_to_date_at = Some(t)).is_some());
        self.save();
        ok
    }

    pub fn forget(&self, key: &str) -> bool {
        let ok = self.change(|s| s.devices.remove(key).is_some());
        self.save();
        ok
    }

    /// The library's files, read again at most every 20 seconds.
    pub async fn library(&self) -> Arc<Vec<LibFile>> {
        let root = self.library_root().await;
        if let Some((at, r, files)) = self.library.lock().unwrap().as_ref() {
            if *r == root && at.elapsed() < Duration::from_secs(20) {
                return files.clone();
            }
        }
        let walk_root = root.clone();
        let files = Arc::new(tokio::task::spawn_blocking(move || walk_library(&walk_root)).await.unwrap_or_default());
        *self.library.lock().unwrap() = Some((Instant::now(), root, files.clone()));
        files
    }

    /// Songs this device doesn't have yet, newest first; every song when the
    /// device isn't tracked. Tidepool for Android pulls these.
    pub async fn waiting_for(&self, device: Option<&str>) -> Vec<LibFile> {
        let lib = self.library().await;
        let saved = self.saved.lock().unwrap().clone();
        let dev = device.and_then(|k| saved.devices.get(k));
        let mut out: Vec<LibFile> = lib.iter().filter(|f| is_media(&f.rel) && !dev.is_some_and(|d| d.has(f))).cloned().collect();
        out.sort_by_key(|f| std::cmp::Reverse(f.mtime));
        out
    }

    /// Everything the phone page shows.
    pub async fn status(&self) -> Value {
        let saved = self.saved.lock().unwrap().clone();
        // Don't ask Tailscale every 30 seconds for a feature that is off.
        let ts = if saved.enabled { self.tailscale.get().await } else { tailscale::Status::default() };
        let lib = self.library().await;
        let root = self.library_root().await;
        let running = self.server.lock().await.as_ref().is_some_and(|h| !h.is_finished());
        let media: Vec<&LibFile> = lib.iter().filter(|f| is_media(&f.rel)).collect();
        let t = now();

        let mut addresses = vec![];
        if let Some(me) = &ts.me {
            for ip in me.ips.iter().filter(|ip| !ip.contains(':')) {
                addresses.push(format!("http://{ip}:{}/", self.port));
            }
            if !me.dns_name.is_empty() {
                addresses.push(format!("http://{}:{}/", me.dns_name, self.port));
            }
        }

        let devices: Vec<Value> = saved
            .devices
            .iter()
            .map(|(key, d)| {
                let mut waiting: Vec<&&LibFile> = media.iter().filter(|f| !d.has(f)).collect();
                waiting.sort_by_key(|f| std::cmp::Reverse(f.mtime));
                let peer = ts.peers.iter().find(|p| p.name.eq_ignore_ascii_case(&d.name) || p.ips.contains(&d.ip));
                json!({
                    "key": key,
                    "name": d.name,
                    "ip": d.ip,
                    "os": d.os,
                    "app": d.app,
                    "online": peer.map(|p| p.online),
                    "active": t - d.last_seen < 30,
                    "firstSeen": d.first_seen,
                    "lastSeen": d.last_seen,
                    "lastFetch": d.last_fetch,
                    "upToDateAt": d.up_to_date_at,
                    "onPhone": media.len() - waiting.len(),
                    "waiting": waiting.len(),
                    "waitingBytes": waiting.iter().map(|f| f.size).sum::<u64>(),
                    "waitingList": waiting.iter().take(20).map(|f| f.rel.clone()).collect::<Vec<_>>(),
                    "recent": d.recent,
                    "bytesSent": d.bytes_sent,
                })
            })
            .collect();

        json!({
            "enabled": saved.enabled,
            "running": running,
            "error": self.server_error.lock().unwrap().clone(),
            "port": self.port,
            "allowLan": self.allow_lan,
            "username": USERNAME,
            "password": saved.password,
            "addresses": addresses,
            "library": {
                "path": root.display().to_string(),
                "tracks": media.len(),
                "bytes": media.iter().map(|f| f.size).sum::<u64>(),
            },
            "tailscale": {
                "running": ts.running,
                "error": ts.error,
                "self": ts.me,
                "phones": ts.peers.iter().filter(|p| p.is_phone()).collect::<Vec<_>>(),
            },
            "devices": devices,
        })
    }
}

/// `FolderSync/…` → "FolderSync".
pub fn app_name(user_agent: &str) -> String {
    let ua = user_agent.to_ascii_lowercase();
    for known in ["FolderSync", "Symfonium", "Poweramp", "VLC", "Kodi"] {
        if ua.contains(&known.to_ascii_lowercase()) {
            return known.to_string();
        }
    }
    user_agent.split(['/', ' ']).next().unwrap_or_default().chars().take(40).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_easy_to_type() {
        let p = new_password();
        assert_eq!(p.len(), 14);
        assert_eq!(p.split('-').count(), 3);
        assert!(p.chars().all(|c| c == '-' || c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert_ne!(p, new_password());
    }

    #[test]
    fn names_the_app() {
        assert_eq!(app_name("FolderSync/4.3.1 (Android)"), "FolderSync");
        assert_eq!(app_name("Symfonium/12.0 okhttp"), "Symfonium");
        assert_eq!(app_name("curl/8.5"), "curl");
    }

    #[test]
    fn up_to_date_and_fetched_files_count_as_on_the_phone() {
        let mut d = Device::default();
        let old = LibFile { rel: "A/old.flac".into(), size: 10, mtime: 100 };
        let new = LibFile { rel: "A/new.flac".into(), size: 20, mtime: 300 };
        assert!(!d.has(&old) && !d.has(&new));
        d.up_to_date_at = Some(200);
        assert!(d.has(&old) && !d.has(&new));
        d.files.insert("A/new.flac".into(), 20);
        assert!(d.has(&new));
        // Downloaded again (different size): waiting again.
        let changed = LibFile { size: 21, ..new };
        assert!(!d.has(&changed));
    }

    #[test]
    fn hides_clutter_and_counts_media() {
        assert!(is_hidden(".thumbnails") && is_hidden("desktop.ini") && is_hidden("Song.flac.part"));
        assert!(!is_hidden("Song.flac"));
        assert!(is_media("A/Song.FLAC") && is_media("B/Clip.mp4"));
        assert!(!is_media("A/Song.lrc") && !is_media("cover.jpg"));
    }
}
