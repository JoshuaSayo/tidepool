//! Laptop sync (Tidepool for Android): copy new songs from Tidepool's Phone
//! sync share on the laptop (WebDAV over Tailscale) into this library, so the
//! phone doesn't download them from Tidal again.
//!
//! The laptop says which songs this phone doesn't have yet
//! (`/.tidepool-waiting`); an older laptop, or any other WebDAV share, is
//! listed in full instead. Songs already in the library (same path and size)
//! or elsewhere on the phone (same file name and size, from Android's media
//! library) are skipped. Nothing on the phone is ever deleted.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;

use crate::config::TiddlConfig;
use crate::queue::Queue;

const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
/// A first copy bigger than this waits for "Copy all" (the laptop library may
/// be much bigger than the phone's storage).
const CONFIRM_ABOVE: u64 = 5 * 1024 * 1024 * 1024;
const DEFAULT_PORT: u16 = 8485;
/// Files copied besides songs: lyrics sit next to them.
const EXTRA: &[&str] = &["lrc"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    enabled: bool,
    url: String,
    password: String,
    interval_minutes: u32,
    /// The user said yes to a big first copy.
    allow_big: bool,
    last: Option<LastRun>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LastRun {
    pub at: i64,
    pub copied: usize,
    pub bytes: u64,
    pub already: usize,
    pub failed: usize,
    /// Songs left to copy, and their size.
    pub waiting: usize,
    pub waiting_bytes: u64,
    pub error: Option<String>,
    pub needs_confirm: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    current: String,
    done: usize,
    total: usize,
    bytes_done: u64,
    bytes_total: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFile {
    /// Relative path, `/`-separated, decoded.
    pub rel: String,
    pub size: u64,
}

pub struct Laptop {
    file: PathBuf,
    saved: Mutex<Saved>,
    running: Mutex<Option<Progress>>,
    http: reqwest::Client,
    config: Arc<RwLock<TiddlConfig>>,
    queue: Arc<Queue>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Laptop {
    pub fn load(file: PathBuf, http: reqwest::Client, config: Arc<RwLock<TiddlConfig>>, queue: Arc<Queue>) -> Arc<Self> {
        let saved: Saved = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Arc::new(Self { file, saved: Mutex::new(saved), running: Mutex::new(None), http, config, queue })
    }

    fn save(&self) {
        let saved = self.saved.lock().unwrap().clone();
        if let Ok(text) = serde_json::to_string_pretty(&saved) {
            let _ = crate::server::security::write_private(&self.file, &text);
        }
    }

    fn interval(&self) -> i64 {
        let m = self.saved.lock().unwrap().interval_minutes;
        i64::from(if m == 0 { 60 } else { m.max(10) }) * 60
    }

    pub fn status(&self) -> Value {
        let s = self.saved.lock().unwrap().clone();
        let running = self.running.lock().unwrap().clone();
        json!({
            "enabled": s.enabled,
            "url": s.url,
            "hasPassword": !s.password.is_empty(),
            "intervalMinutes": self.interval() / 60,
            "running": running.is_some(),
            "progress": running,
            "last": s.last,
        })
    }

    /// `{ enabled, url, password, intervalMinutes }`, any of them.
    pub fn update(self: &Arc<Self>, map: &serde_json::Map<String, Value>) {
        let start = {
            let mut s = self.saved.lock().unwrap();
            if let Some(u) = map.get("url").and_then(Value::as_str) {
                if u.trim() != s.url {
                    s.allow_big = false;
                    s.last = None;
                }
                s.url = u.trim().to_string();
            }
            if let Some(p) = map.get("password").and_then(Value::as_str).filter(|p| !p.trim().is_empty()) {
                s.password = p.trim().to_string();
            }
            if let Some(m) = map.get("intervalMinutes").and_then(Value::as_u64) {
                s.interval_minutes = m.clamp(10, 24 * 60) as u32;
            }
            let was = s.enabled;
            if let Some(on) = map.get("enabled").and_then(Value::as_bool) {
                s.enabled = on;
            }
            s.enabled && !was
        };
        self.save();
        if start {
            self.run_now(false);
        }
    }

    /// Start a copy now (unless one is running). `confirm` allows a big first copy.
    pub fn run_now(self: &Arc<Self>, confirm: bool) -> bool {
        {
            let mut r = self.running.lock().unwrap();
            if r.is_some() {
                return false;
            }
            *r = Some(Progress::default());
        }
        if confirm {
            self.saved.lock().unwrap().allow_big = true;
            self.save();
        }
        let me = self.clone();
        tokio::spawn(async move {
            let result = me.run().await;
            let mut last = match result {
                Ok(last) => last,
                Err(e) => LastRun { error: Some(format!("{e:#}")), ..Default::default() },
            };
            last.at = now();
            match &last.error {
                Some(e) => tracing::warn!("💻 Laptop sync: {e}"),
                None if last.copied > 0 => tracing::info!("💻 Laptop sync: copied {} songs", last.copied),
                None => {}
            }
            me.saved.lock().unwrap().last = Some(last);
            me.save();
            *me.running.lock().unwrap() = None;
        });
        true
    }

    /// Checks every minute (by the wall clock, which keeps going while a phone
    /// sleeps) whether a copy is due.
    pub fn start(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(me) = weak.upgrade() else { return };
                let (enabled, last_at) = {
                    let s = me.saved.lock().unwrap();
                    (s.enabled && !s.url.is_empty(), s.last.as_ref().map(|l| l.at).unwrap_or(0))
                };
                if enabled && now() - last_at >= me.interval() && me.queue.hold().await.is_none() {
                    me.run_now(false);
                }
            }
        });
    }

    fn set_progress(&self, f: impl FnOnce(&mut Progress)) {
        if let Some(p) = self.running.lock().unwrap().as_mut() {
            f(p);
        }
    }

    async fn run(&self) -> Result<LastRun> {
        let (url, password, allow_big) = {
            let s = self.saved.lock().unwrap();
            (s.url.clone(), s.password.clone(), s.allow_big)
        };
        if url.is_empty() {
            bail!("Enter the laptop's address first");
        }
        if let Some(reason) = self.queue.hold().await {
            bail!("{reason}");
        }
        let base = base_url(&url)?;
        let remote = self.list(&base, &password).await?;
        let root = self.config.read().await.download.download_path();
        let phone = crate::device_songs::current();

        let mut todo = vec![];
        let mut already = 0;
        for f in remote.into_iter().filter(|f| wanted(&f.rel)) {
            let Some(dest) = local_path(&root, &f.rel) else { continue };
            let in_library = std::fs::metadata(&dest).is_ok_and(|m| m.len() == f.size);
            let elsewhere = phone.as_ref().is_some_and(|p| p.has_file(file_name(&f.rel), f.size));
            if in_library || elsewhere {
                already += 1;
            } else {
                todo.push((f, dest));
            }
        }
        let total_bytes: u64 = todo.iter().map(|(f, _)| f.size).sum();
        let mut last = LastRun { already, waiting: todo.len(), waiting_bytes: total_bytes, ..Default::default() };
        if total_bytes > CONFIRM_ABOVE && !allow_big {
            last.needs_confirm = true;
            return Ok(last);
        }
        self.set_progress(|p| {
            p.total = todo.len();
            p.bytes_total = total_bytes;
        });
        for (f, dest) in todo {
            if let Some(reason) = self.queue.hold().await {
                last.error = Some(format!("{reason}. The rest follows at the next check."));
                break;
            }
            self.set_progress(|p| p.current = f.rel.clone());
            match self.fetch(&base, &password, &f, &dest).await {
                Ok(()) => {
                    last.copied += 1;
                    last.bytes += f.size;
                    last.waiting -= 1;
                    last.waiting_bytes -= f.size;
                }
                Err(e) => {
                    last.failed += 1;
                    tracing::warn!("💻 Laptop sync: {}: {e:#}", f.rel);
                    if last.failed >= 5 && last.copied == 0 {
                        last.error = Some(format!("Copying failed: {e:#}"));
                        break;
                    }
                }
            }
            self.set_progress(|p| p.done += 1);
        }
        Ok(last)
    }

    /// The laptop's list of songs this phone doesn't have, else the whole share.
    async fn list(&self, base: &url::Url, password: &str) -> Result<Vec<RemoteFile>> {
        let waiting = base.join(".tidepool-waiting")?;
        let res = self.request(reqwest::Method::GET, waiting, password).send().await.map_err(unreachable)?;
        match res.status().as_u16() {
            200 => {
                #[derive(Deserialize)]
                struct W {
                    files: Vec<WF>,
                }
                #[derive(Deserialize)]
                struct WF {
                    path: String,
                    size: u64,
                }
                let w: W = res.json().await.context("reading the laptop's list")?;
                return Ok(w.files.into_iter().map(|f| RemoteFile { rel: f.path, size: f.size }).collect());
            }
            401 => bail!("Wrong password: copy it from Phone sync on the laptop"),
            403 => bail!("The laptop refused the connection: connect through Tailscale"),
            _ => {}
        }
        let res = self
            .request(reqwest::Method::from_bytes(b"PROPFIND")?, base.clone(), password)
            .header("Depth", "infinity")
            .send()
            .await
            .map_err(unreachable)?;
        match res.status().as_u16() {
            207 => parse_propfind(&res.text().await?, base.path()),
            401 => bail!("Wrong password: copy it from Phone sync on the laptop"),
            code => bail!("The laptop answered {code}"),
        }
    }

    fn request(&self, method: reqwest::Method, url: url::Url, password: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, url)
            .basic_auth(crate::phone::USERNAME, Some(password))
            .header(reqwest::header::USER_AGENT, concat!("Tidepool-Android/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(60 * 30))
    }

    async fn fetch(&self, base: &url::Url, password: &str, f: &RemoteFile, dest: &Path) -> Result<()> {
        let encoded: Vec<String> = f.rel.split('/').map(|s| utf8_percent_encode(s, SEGMENT).to_string()).collect();
        let url = base.join(&encoded.join("/"))?;
        let res = self.request(reqwest::Method::GET, url, password).send().await.map_err(unreachable)?.error_for_status()?;
        if let Some(dir) = dest.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let part = PathBuf::from(format!("{}.part", dest.display()));
        let written = std::sync::atomic::AtomicU64::new(0);
        let result = async {
            let mut out = tokio::io::BufWriter::with_capacity(1 << 20, tokio::fs::File::create(&part).await?);
            let mut body = res.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk?;
                out.write_all(&chunk).await?;
                written.fetch_add(chunk.len() as u64, std::sync::atomic::Ordering::Relaxed);
                self.set_progress(|p| p.bytes_done += chunk.len() as u64);
            }
            out.flush().await?;
            out.into_inner().sync_all().await?;
            let got = written.load(std::sync::atomic::Ordering::Relaxed);
            if got != f.size {
                bail!("got {got} of {} bytes", f.size);
            }
            tokio::fs::rename(&part, dest).await?;
            Ok::<(), anyhow::Error>(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
            let got = written.load(std::sync::atomic::Ordering::Relaxed);
            self.set_progress(|p| p.bytes_done = p.bytes_done.saturating_sub(got));
        }
        result
    }
}

fn unreachable(e: reqwest::Error) -> anyhow::Error {
    anyhow!("Can't reach the laptop ({e}). Is Tailscale on on both, and Tidepool running on the laptop with Phone sync on?")
}

/// `100.91.72.99` → `http://100.91.72.99:8485/`.
pub fn base_url(input: &str) -> Result<url::Url> {
    let t = input.trim();
    let with_scheme = if t.contains("://") { t.to_string() } else { format!("http://{t}") };
    let mut u = url::Url::parse(&with_scheme).with_context(|| format!("\"{t}\" is not an address"))?;
    if u.port().is_none() && !t.contains("://") {
        let _ = u.set_port(Some(DEFAULT_PORT));
    }
    if !u.path().ends_with('/') {
        let p = format!("{}/", u.path());
        u.set_path(&p);
    }
    Ok(u)
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn wanted(rel: &str) -> bool {
    let ext = rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    crate::phone::is_media(rel) || EXTRA.contains(&ext.as_str())
}

/// Where a remote file goes; None for paths that would leave the library.
pub fn local_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut p = root.to_path_buf();
    let mut any = false;
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(['\\', ':', '\0']) || crate::phone::is_hidden(seg) {
            return None;
        }
        p.push(seg);
        any = true;
    }
    any.then_some(p)
}

/// Files (not folders) in a PROPFIND answer, relative to `base_path`.
pub fn parse_propfind(xml: &str, base_path: &str) -> Result<Vec<RemoteFile>> {
    let doc = roxmltree::Document::parse(xml).context("reading the laptop's file list")?;
    let mut out = vec![];
    for r in doc.descendants().filter(|n| n.tag_name().name() == "response") {
        let find = |name: &str| r.descendants().find(|n| n.tag_name().name() == name);
        if find("collection").is_some() {
            continue;
        }
        let Some(href) = find("href").and_then(|n| n.text()) else { continue };
        // Some servers send full URLs.
        let path = match url::Url::parse(href) {
            Ok(u) => u.path().to_string(),
            Err(_) => href.to_string(),
        };
        let path = percent_decode_str(&path).decode_utf8_lossy().to_string();
        let decoded_base = percent_decode_str(base_path).decode_utf8_lossy().to_string();
        let Some(rel) = path.strip_prefix(&decoded_base).or_else(|| path.strip_prefix('/')) else { continue };
        let size = find("getcontentlength").and_then(|n| n.text()).and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        if !rel.is_empty() {
            out.push(RemoteFile { rel: rel.trim_matches('/').to_string(), size });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(base_url("100.91.72.99").unwrap().as_str(), "http://100.91.72.99:8485/");
        assert_eq!(base_url("deuswa").unwrap().as_str(), "http://deuswa:8485/");
        assert_eq!(base_url("http://100.91.72.99:8485").unwrap().as_str(), "http://100.91.72.99:8485/");
        assert_eq!(base_url("https://nas.local/music").unwrap().as_str(), "https://nas.local/music/");
    }

    #[test]
    fn remote_paths_stay_in_the_library() {
        let root = Path::new("/sd/Music/Tidepool");
        assert_eq!(local_path(root, "A/B.flac").unwrap(), root.join("A").join("B.flac"));
        for bad in ["../x.flac", "A/../../x.flac", "/x.flac", "A//B.flac", "A\\B.flac", ".hidden/x.flac", "C:/x.flac", ""] {
            assert!(local_path(root, bad).is_none(), "{bad}");
        }
    }

    fn test_queue(data: &Path, lib: &Path) -> (Arc<Queue>, Arc<RwLock<TiddlConfig>>, reqwest::Client) {
        let http = reqwest::Client::new();
        let mut cfg = TiddlConfig::default();
        cfg.download.download_path = lib.display().to_string();
        let config = Arc::new(RwLock::new(cfg));
        let paths = crate::paths::Paths::new(data.to_path_buf());
        paths.ensure().unwrap();
        let auth = crate::auth::AuthStore::load(paths.auth_json.clone(), http.clone());
        let api = crate::tidal::TidalApi::new(http.clone(), auth);
        let history = Arc::new(crate::history::History::load(paths.history_file.clone(), false));
        (Queue::new(paths, api, http.clone(), config.clone(), history), config, http)
    }

    #[tokio::test]
    async fn copies_new_songs_from_the_laptop() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (laptop_lib, laptop_data, phone_lib, phone_data) =
            (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(laptop_lib.path().join("Paramore")).unwrap();
        std::fs::write(laptop_lib.path().join("Paramore/Misery Business.flac"), vec![7u8; 1000]).unwrap();
        std::fs::write(laptop_lib.path().join("Paramore/Ignorance.flac"), vec![1u8; 500]).unwrap();
        std::fs::write(laptop_lib.path().join("Paramore/cover.jpg"), b"jpg").unwrap();
        std::fs::create_dir_all(phone_lib.path().join("Paramore")).unwrap();
        std::fs::write(phone_lib.path().join("Paramore/Ignorance.flac"), vec![1u8; 500]).unwrap();
        let (_share, url) = crate::phone::webdav::tests::server(laptop_lib.path(), laptop_data.path()).await;

        let (queue, config, http) = test_queue(phone_data.path(), phone_lib.path());
        let laptop = Laptop::load(phone_data.path().join("laptop.json"), http, config, queue.clone());
        let settings = json!({ "url": url, "password": "pass-word-1234" });
        laptop.update(settings.as_object().unwrap());

        let last = laptop.run().await.unwrap();
        assert_eq!((last.copied, last.already, last.waiting, last.error), (1, 1, 0, None));
        assert_eq!(std::fs::read(phone_lib.path().join("Paramore/Misery Business.flac")).unwrap().len(), 1000);
        assert!(!phone_lib.path().join("Paramore/cover.jpg").exists());

        // The laptop now knows the phone has it: nothing new to copy.
        let last = laptop.run().await.unwrap();
        assert_eq!(last.copied, 0);

        // Held downloads (Wi-Fi only...) hold laptop copies too.
        queue.set_hold(Some("Waiting for Wi-Fi".into())).await;
        assert!(laptop.run().await.unwrap_err().to_string().contains("Wi-Fi"));
        queue.set_hold(None).await;

        // A wrong password says so.
        laptop.update(json!({ "password": "nope" }).as_object().unwrap());
        assert!(laptop.run().await.unwrap_err().to_string().contains("Wrong password"));
    }

    #[test]
    fn reads_tidepools_share_listing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Röyksopp")).unwrap();
        std::fs::write(dir.path().join("Röyksopp").join("Eple 1.flac"), b"12345").unwrap();
        let xml = crate::phone::webdav::propfind_body(dir.path(), &[], None).unwrap();
        let files = parse_propfind(&xml, "/").unwrap();
        assert_eq!(files, vec![RemoteFile { rel: "Röyksopp/Eple 1.flac".into(), size: 5 }]);
    }
}
