//! The download queue: a port of Tidarr's processing stack and queue manager.
//!
//! One download slot and one post-processing slot run in parallel. Items move
//! `queue_download → download → queue_processing → processing → finished`
//! (or `error`). The queue is saved to `queue.json` and streamed to the UI.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::{broadcast, Mutex, RwLock};
use tokio::task::JoinHandle;

use crate::config::TiddlConfig;
use crate::download::{Engine, Job, Outcome, Reporter};
use crate::paths::Paths;
use crate::tidal::models::Album;
use crate::tidal::TidalApi;

const MAX_RETRIES: u32 = 3;
const RATE_LIMIT_RETRY: Duration = Duration::from_secs(120);
const MAX_LOG_LINES: usize = 500;

pub(crate) fn id_from_any<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        _ => Err(serde::de::Error::custom("id must be a string or number")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Progress {
    pub current: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    #[serde(deserialize_with = "id_from_any")]
    pub id: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub title: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default = "queued")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atmos_filter: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limited: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_retry_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
}

fn queued() -> String {
    "queue_download".into()
}

impl Item {
    /// Resource id: from the Tidal URL (`.../album/123`), else the item id.
    pub fn resource_id(&self) -> String {
        let types = ["track", "video", "album", "playlist", "artist", "mix"];
        let path = url::Url::parse(&self.url).map(|u| u.path().to_string()).unwrap_or_else(|_| self.url.clone());
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if let Some(pos) = segs.iter().position(|s| types.contains(s)) {
            if let Some(id) = segs.get(pos + 1) {
                return id.to_string();
            }
        }
        self.id.clone()
    }
}

#[derive(Default)]
struct State {
    items: Vec<Item>,
    paused: bool,
    /// Why downloads wait without being paused by the user, e.g. "Waiting for
    /// Wi-Fi" (set by the Android app). Downloads resume when it clears.
    hold: Option<String>,
    outputs: HashMap<String, VecDeque<String>>,
    download_task: Option<(String, JoinHandle<()>)>,
    rate_timers: HashMap<String, JoinHandle<()>>,
}

#[derive(Clone, Debug)]
pub struct OutputEvent {
    pub id: String,
    pub output: String,
}

pub struct Queue {
    state: Mutex<State>,
    paths: Paths,
    api: TidalApi,
    http: reqwest::Client,
    config: Arc<RwLock<TiddlConfig>>,
    history: Arc<crate::history::History>,
    pub list_tx: broadcast::Sender<String>,
    pub output_tx: broadcast::Sender<OutputEvent>,
    /// Finished downloads the engine may not write itself (Android SD cards),
    /// waiting for the Android app to copy them with Android's folder access.
    handoffs: std::sync::Mutex<HashMap<String, Handoff>>,
    me: Weak<Queue>,
}

struct Handoff {
    dir: PathBuf,
    library: PathBuf,
    taken: bool,
    tx: Option<tokio::sync::oneshot::Sender<HandoffResult>>,
}

/// The Android app's answer to a hand-off.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HandoffResult {
    pub moved: usize,
    pub failed: Vec<HandoffFailure>,
    /// "no_access" when no SD card folder access was given, else a message.
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HandoffFailure {
    pub file: String,
    pub error: String,
}

struct ItemReporter {
    queue: Weak<Queue>,
    id: String,
}

impl Reporter for ItemReporter {
    fn log(&self, line: String) {
        tracing::info!("[{}] {}", self.id, line);
        if let Some(q) = self.queue.upgrade() {
            let id = self.id.clone();
            tokio::spawn(async move { q.add_log(&id, line, false).await });
        }
    }
    fn progress(&self, done: u32, total: u32) {
        if let Some(q) = self.queue.upgrade() {
            let id = self.id.clone();
            tokio::spawn(async move { q.set_progress(&id, done, total).await });
        }
    }
}

impl Queue {
    pub fn new(
        paths: Paths,
        api: TidalApi,
        http: reqwest::Client,
        config: Arc<RwLock<TiddlConfig>>,
        history: Arc<crate::history::History>,
    ) -> Arc<Self> {
        let (list_tx, _) = broadcast::channel(64);
        let (output_tx, _) = broadcast::channel(256);
        Arc::new_cyclic(|me| Self {
            state: Mutex::new(State::default()),
            paths,
            api,
            http,
            config,
            history,
            list_tx,
            output_tx,
            handoffs: Default::default(),
            me: me.clone(),
        })
    }

    fn arc(&self) -> Arc<Queue> {
        self.me.upgrade().expect("queue alive")
    }

    // ---- persistence & notifications ---------------------------------

    pub async fn load(&self, start_paused: bool) {
        let items: Vec<Item> =
            std::fs::read_to_string(&self.paths.queue_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        {
            let mut st = self.state.lock().await;
            st.paused = start_paused;
            for mut it in items {
                if matches!(it.status.as_str(), "download" | "queue" | "processing" | "queue_processing" | "no_download") {
                    it.status = "queue_download".into();
                }
                it.rate_limit_retry_at = None;
                if !st.items.iter().any(|x| x.id == it.id) {
                    st.items.push(it);
                }
            }
        }
        // Leftovers of items no longer queued. Folders of queued items are kept,
        // so an interrupted download resumes instead of starting over.
        let keep: HashSet<String> = self.state.lock().await.items.iter().map(|i| crate::paths::sanitize_id(&i.id)).collect();
        if let Ok(rd) = std::fs::read_dir(&self.paths.processing) {
            for e in rd.flatten() {
                if !keep.contains(&e.file_name().to_string_lossy().to_string()) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        self.process().await;
    }

    async fn save(&self, st: &State) {
        let text = serde_json::to_string_pretty(&st.items).unwrap_or_else(|_| "[]".into());
        if let Err(e) = tokio::fs::write(&self.paths.queue_file, text).await {
            tracing::warn!("saving queue: {e}");
        }
    }

    fn payload(st: &State) -> String {
        serde_json::json!({
            "items": st.items,
            "isPaused": st.paused,
            "hold": st.hold,
            "batchCount": 0,
            "batchResumeAt": serde_json::Value::Null,
        })
        .to_string()
    }

    fn notify(&self, st: &State) {
        let _ = self.list_tx.send(Self::payload(st));
    }

    pub async fn snapshot_payload(&self) -> String {
        Self::payload(&*self.state.lock().await)
    }

    pub async fn items(&self) -> Vec<Item> {
        self.state.lock().await.items.clone()
    }

    pub async fn get_item(&self, id: &str) -> Option<Item> {
        self.state.lock().await.items.iter().find(|i| i.id == id).cloned()
    }

    /// True while something is downloading or being post-processed.
    pub async fn is_busy(&self) -> bool {
        self.state.lock().await.items.iter().any(|i| matches!(i.status.as_str(), "download" | "processing"))
    }

    pub async fn status(&self) -> serde_json::Value {
        let st = self.state.lock().await;
        serde_json::json!({ "isPaused": st.paused, "hold": st.hold, "batchCount": 0, "batchResumeAt": serde_json::Value::Null })
    }

    pub async fn output(&self, id: &str) -> String {
        let st = self.state.lock().await;
        st.outputs.get(id).map(|v| v.iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default()
    }

    async fn add_log(&self, id: &str, line: String, replace_last: bool) {
        let output = {
            let mut st = self.state.lock().await;
            let buf = st.outputs.entry(id.to_string()).or_default();
            if replace_last && !buf.is_empty() {
                *buf.back_mut().unwrap() = line;
            } else {
                buf.push_back(line);
                while buf.len() > MAX_LOG_LINES {
                    buf.pop_front();
                }
            }
            buf.iter().cloned().collect::<Vec<_>>().join("\n")
        };
        let _ = self.output_tx.send(OutputEvent { id: id.to_string(), output });
    }

    async fn set_progress(&self, id: &str, done: u32, total: u32) {
        let mut st = self.state.lock().await;
        if let Some(it) = st.items.iter_mut().find(|i| i.id == id) {
            it.progress = Some(Progress { current: done, total });
        }
        self.notify(&st);
    }

    async fn update<F: FnOnce(&mut Item)>(&self, id: &str, f: F) -> Option<Item> {
        let mut st = self.state.lock().await;
        let it = st.items.iter_mut().find(|i| i.id == id)?;
        f(it);
        let copy = it.clone();
        self.save(&st).await;
        self.notify(&st);
        Some(copy)
    }

    // ---- public actions ----------------------------------------------

    pub async fn add(&self, item: Item) {
        self.remove(&item.id).await;
        {
            let mut st = self.state.lock().await;
            st.items.push(item);
            self.save(&st).await;
            self.notify(&st);
        }
        self.process().await;
    }

    /// Insert items before the first queued one (used to expand an artist).
    async fn add_front(&self, items: Vec<Item>) {
        {
            let mut st = self.state.lock().await;
            let existing: HashSet<String> = st.items.iter().map(|i| i.id.clone()).collect();
            let new: Vec<Item> = items.into_iter().filter(|i| !existing.contains(&i.id)).collect();
            let pos = st.items.iter().position(|i| i.status == "queue_download").unwrap_or(st.items.len());
            st.items.splice(pos..pos, new);
            self.save(&st).await;
            self.notify(&st);
        }
    }

    pub async fn remove(&self, id: &str) {
        let removed = {
            let mut st = self.state.lock().await;
            let Some(pos) = st.items.iter().position(|i| i.id == id) else { return };
            st.items.remove(pos);
            st.outputs.remove(id);
            if let Some(t) = st.rate_timers.remove(id) {
                t.abort();
            }
            if st.download_task.as_ref().is_some_and(|(tid, _)| tid == id) {
                if let Some((_, h)) = st.download_task.take() {
                    h.abort();
                }
            }
            self.save(&st).await;
            self.notify(&st);
            true
        };
        if removed {
            self.clean_folder(id).await;
            self.process().await;
        }
    }

    pub async fn remove_all(&self) {
        let ids: Vec<String> = {
            let mut st = self.state.lock().await;
            if let Some((_, h)) = st.download_task.take() {
                h.abort();
            }
            for (_, t) in st.rate_timers.drain() {
                t.abort();
            }
            let ids = st.items.iter().map(|i| i.id.clone()).collect();
            st.items.clear();
            st.outputs.clear();
            self.save(&st).await;
            self.notify(&st);
            ids
        };
        for id in ids {
            self.clean_folder(&id).await;
        }
    }

    pub async fn remove_finished(&self) {
        let ids: Vec<String> = {
            let mut st = self.state.lock().await;
            let ids: Vec<String> =
                st.items.iter().filter(|i| i.status == "finished" || i.status == "error").map(|i| i.id.clone()).collect();
            st.items.retain(|i| !ids.contains(&i.id));
            for id in &ids {
                st.outputs.remove(id);
            }
            self.save(&st).await;
            self.notify(&st);
            ids
        };
        for id in ids {
            self.clean_folder(&id).await;
        }
    }

    pub async fn retry_failed(&self) {
        {
            let mut st = self.state.lock().await;
            for it in st.items.iter_mut().filter(|i| i.status == "error") {
                it.status = "queue_download".into();
                it.error = false;
                it.retry_count = Some(0);
                it.network_error = Some(false);
                it.error_stage = None;
            }
            self.save(&st).await;
            self.notify(&st);
        }
        self.process().await;
    }

    /// Hold downloads for a reason (Wi-Fi only, charging only, low storage),
    /// or release them with None. Like pause, the current download stops and
    /// restarts later; songs it finished are kept.
    pub async fn set_hold(&self, reason: Option<String>) {
        let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        let release = {
            let mut st = self.state.lock().await;
            if st.hold == reason {
                return;
            }
            match &reason {
                Some(r) => tracing::info!("⏸️ Downloads on hold: {r}"),
                None => tracing::info!("▶️ Downloads no longer on hold"),
            }
            let was_held = st.hold.is_some();
            st.hold = reason.clone();
            if !was_held && reason.is_some() {
                Self::stop_current(&mut st);
                self.save(&st).await;
            }
            self.notify(&st);
            reason.is_none()
        };
        if release {
            self.process().await;
        }
    }

    pub async fn hold(&self) -> Option<String> {
        self.state.lock().await.hold.clone()
    }

    /// Stop the running download and put its item back in the queue.
    fn stop_current(st: &mut State) {
        if let Some((id, h)) = st.download_task.take() {
            h.abort();
            if let Some(t) = st.rate_timers.remove(&id) {
                t.abort();
            }
            if let Some(it) = st.items.iter_mut().find(|i| i.id == id) {
                it.status = "queue_download".into();
                it.rate_limit_retry_at = None;
                it.progress = None;
            }
            st.outputs.insert(id.clone(), VecDeque::new());
        }
    }

    pub async fn pause(&self) {
        let mut st = self.state.lock().await;
        st.paused = true;
        if let Some((id, h)) = st.download_task.take() {
            h.abort();
            if let Some(t) = st.rate_timers.remove(&id) {
                t.abort();
            }
            if let Some(it) = st.items.iter_mut().find(|i| i.id == id) {
                it.status = "queue_download".into();
                it.rate_limit_retry_at = None;
                it.progress = None;
            }
            st.outputs.insert(id.clone(), VecDeque::new());
        }
        self.save(&st).await;
        self.notify(&st);
    }

    pub async fn resume(&self) {
        {
            let mut st = self.state.lock().await;
            st.paused = false;
            self.notify(&st);
        }
        self.process().await;
    }

    pub async fn retry_rate_limited_now(&self, id: &str) -> Result<()> {
        let had_timer = {
            let mut st = self.state.lock().await;
            st.rate_timers.remove(id).map(|t| t.abort()).is_some()
        };
        if !had_timer {
            anyhow::bail!("Item {id} is not waiting after a rate limit");
        }
        self.update(id, |it| it.rate_limit_retry_at = None).await;
        self.start_download(id.to_string()).await;
        Ok(())
    }

    pub async fn stop_rate_limited(&self, id: &str) -> Result<()> {
        let had_timer = {
            let mut st = self.state.lock().await;
            let t = st.rate_timers.remove(id).map(|t| t.abort()).is_some();
            if st.download_task.as_ref().is_some_and(|(tid, _)| tid == id) {
                st.download_task = None;
            }
            t
        };
        if !had_timer {
            anyhow::bail!("Item {id} is not waiting after a rate limit");
        }
        self.update(id, |it| {
            it.rate_limit_retry_at = None;
            it.status = "error".into();
            it.error = true;
            it.error_stage = Some("download".into());
        })
        .await;
        self.abandon_download(id).await;
        Ok(())
    }

    pub async fn single_download(&self, id: &str) -> Result<()> {
        let ok = self
            .update(id, |it| {
                if matches!(it.status.as_str(), "queue_download" | "error" | "finished") {
                    it.status = "queue_download".into();
                }
            })
            .await
            .is_some_and(|it| it.status == "queue_download");
        if !ok {
            anyhow::bail!("Item {id} cannot be individually downloaded");
        }
        self.start_download(id.to_string()).await;
        Ok(())
    }

    pub async fn retry_post_processing(&self, id: &str) -> Result<()> {
        {
            let st = self.state.lock().await;
            if st.items.iter().any(|i| i.status == "processing") {
                anyhow::bail!("Another item is already post-processing, please retry once it completes");
            }
            if !st.items.iter().any(|i| i.id == id && i.status == "error") {
                anyhow::bail!("Item {id} is not in error status");
            }
        }
        self.update(id, |it| {
            it.status = "processing".into();
            it.error = false;
        })
        .await;
        let q = self.arc();
        let id = id.to_string();
        tokio::spawn(async move { q.post_process(id).await });
        Ok(())
    }

    // ---- scheduling ----------------------------------------------------

    /// Start the next download and the next post-processing if their slot is free.
    pub fn process(&self) -> futures_util::future::BoxFuture<'_, ()> {
        Box::pin(async move {
            let (next_dl, next_pp) = {
                let st = self.state.lock().await;
                let downloading = st.items.iter().any(|i| i.status == "download");
                let processing = st.items.iter().any(|i| i.status == "processing");
                let dl = if !downloading && !st.paused && st.hold.is_none() {
                    st.items.iter().find(|i| i.status == "queue_download").map(|i| i.id.clone())
                } else {
                    None
                };
                let pp = if !processing { st.items.iter().find(|i| i.status == "queue_processing").map(|i| i.id.clone()) } else { None };
                (dl, pp)
            };
            if let Some(id) = next_dl {
                self.start_download(id).await;
            }
            if let Some(id) = next_pp {
                self.update(&id, |it| it.status = "processing".into()).await;
                let q = self.arc();
                tokio::spawn(async move { q.post_process(id).await });
            }
        })
    }

    // Boxed: download → finish_download → start_download is recursive.
    fn start_download(&self, id: String) -> futures_util::future::BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.state.lock().await.hold.is_some() {
                // Waits in the queue until the hold clears (then `process` starts it).
                self.update(&id, |it| {
                    it.status = "queue_download".into();
                    it.loading = false;
                })
                .await;
                return;
            }
            let Some(item) = self
                .update(&id, |it| {
                    it.status = "download".into();
                    it.loading = true;
                    it.error = false;
                })
                .await
            else {
                return;
            };
            {
                let mut st = self.state.lock().await;
                st.outputs.insert(id.clone(), VecDeque::new());
            }
            // Tracks finished in an earlier attempt are kept and skipped; half-written files are not.
            let dir = self.paths.item_processing_dir(&id);
            let _ = tokio::task::spawn_blocking(move || remove_partials(&dir)).await;
            let q = self.arc();
            // Hold the lock while spawning so the task can't finish before its handle is stored.
            let mut st = self.state.lock().await;
            let handle = tokio::spawn(async move { q.download(item).await });
            st.download_task = Some((id, handle));
        })
    }

    async fn download(self: Arc<Self>, item: Item) {
        let id = item.id.clone();
        self.add_log(&id, "---------------------".into(), false).await;
        self.add_log(&id, format!("🎵 DOWNLOAD {} {} - {}", item.kind, item.artist, item.title), false).await;
        self.add_log(&id, "---------------------".into(), false).await;
        if !matches!(item.kind.as_str(), "artist" | "favorite_albums") {
            let library = self.config.read().await.download.download_path();
            self.add_log(
                &id,
                format!(
                    "📁 Files are saved in {} first and moved to {} when this download finishes.",
                    self.paths.item_processing_dir(&id).display(),
                    library.display()
                ),
                false,
            )
            .await;
        }

        // Artists and favorite albums are expanded into album items, like Tidarr.
        let expand_artist = item.kind == "artist" && std::env::var("ARTIST_SINGLE_DOWNLOAD").as_deref() != Ok("true");
        if expand_artist || item.kind == "favorite_albums" {
            match self.expand(&item).await {
                Ok(n) => self.add_log(&id, format!("✅ Added {n} albums to the queue"), false).await,
                Err(e) => self.add_log(&id, format!("❌ Could not list albums: {e:#}"), false).await,
            }
            {
                let mut st = self.state.lock().await;
                st.download_task = None;
            }
            self.remove(&id).await;
            return;
        }

        let cfg = self.config.read().await.clone();
        let job = Job {
            kind: item.kind.clone(),
            id: item.resource_id(),
            title: item.title.clone(),
            quality: item.quality.clone().unwrap_or_else(|| cfg.download.track_quality.clone()),
            atmos_filter: item.atmos_filter.clone(),
            out_dir: self.paths.item_processing_dir(&id),
        };
        let reporter = Arc::new(ItemReporter { queue: self.me.clone(), id: id.clone() });
        let engine = Arc::new(Engine::new(self.api.clone(), self.http.clone(), cfg, reporter, job));
        let result = engine.run().await;
        self.finish_download(&id, result).await;
    }

    async fn finish_download(&self, id: &str, result: Result<Outcome>) {
        {
            let mut st = self.state.lock().await;
            if st.download_task.as_ref().is_some_and(|(tid, _)| tid == id) {
                st.download_task = None;
            }
        }
        let (failed, network, rate_limited) = match &result {
            Ok(o) => (o.failed > 0, o.network_error, o.rate_limited),
            Err(e) => {
                self.add_log(id, format!("❌ Download failed: {e:#}"), false).await;
                let network = e.downcast_ref::<crate::tidal::ApiError>().is_some_and(|a| a.is_network())
                    || e.downcast_ref::<reqwest::Error>().is_some();
                let rl = e.downcast_ref::<crate::tidal::ApiError>().is_some_and(|a| matches!(a, crate::tidal::ApiError::RateLimited));
                (true, network, rl)
            }
        };

        if rate_limited {
            let at = chrono::Utc::now().timestamp_millis() + RATE_LIMIT_RETRY.as_millis() as i64;
            self.update(id, |it| {
                it.rate_limited = Some(true);
                it.rate_limit_retry_at = Some(at);
            })
            .await;
            self.add_log(id, "⏳ [RATE LIMIT] Tidal is rate limiting requests. Retrying in 2 min...".into(), false).await;
            let q = self.arc();
            let tid = id.to_string();
            let timer = tokio::spawn(async move {
                tokio::time::sleep(RATE_LIMIT_RETRY).await;
                {
                    let mut st = q.state.lock().await;
                    st.rate_timers.remove(&tid);
                }
                q.update(&tid, |it| it.rate_limit_retry_at = None).await;
                q.start_download(tid).await;
            });
            let mut st = self.state.lock().await;
            st.rate_timers.insert(id.to_string(), timer);
            return;
        }

        if failed {
            let item = self
                .update(id, |it| {
                    it.status = "error".into();
                    it.error = true;
                    it.loading = false;
                    it.network_error = Some(network);
                    it.rate_limited = Some(false);
                    it.error_stage = Some("download".into());
                })
                .await;
            let Some(item) = item else { return };
            let retries = item.retry_count.unwrap_or(0);
            if network && retries < MAX_RETRIES {
                self.add_log(id, format!("🔄 [RETRY] Retrying download (attempt {}/{MAX_RETRIES})...", retries + 1), false).await;
                self.update(id, |it| it.retry_count = Some(retries + 1)).await;
                self.start_download(id.to_string()).await;
                return;
            }
            if !network {
                self.add_log(id, "⛔ [RETRY] Non-retriable error (content/quality issue). Skipping retries.".into(), false).await;
            }
            self.abandon_download(id).await;
            return;
        }

        self.update(id, |it| {
            it.status = "queue_processing".into();
            it.loading = false;
            it.error_stage = None;
            it.rate_limited = Some(false);
        })
        .await;
        self.process().await;
    }

    /// Rescue partial downloads into post-processing, else clean up.
    async fn abandon_download(&self, id: &str) {
        if has_files(&self.paths.item_processing_dir(id)) {
            self.update(id, |it| it.status = "queue_processing".into()).await;
        } else {
            self.clean_folder(id).await;
        }
        self.process().await;
    }

    async fn expand(&self, item: &Item) -> Result<usize> {
        let albums: Vec<Album> = if item.kind == "artist" {
            let aid = item.resource_id();
            let singles = self.config.read().await.download.singles_filter.clone();
            let mut all = vec![];
            if singles != "only" {
                all.extend(self.api.artist_albums(&aid, false).await?);
            }
            if singles == "only" || singles == "include" {
                all.extend(self.api.artist_albums(&aid, true).await?);
            }
            dedupe_albums(all)
        } else {
            self.api.favorite_albums().await?
        };
        let n = albums.len();
        let items = albums
            .into_iter()
            .map(|a| Item {
                id: a.id.to_string(),
                artist: a.artists.first().map(|x| x.name.clone()).or(a.artist.map(|x| x.name)).unwrap_or_else(|| item.artist.clone()),
                title: a.title,
                kind: "album".into(),
                status: "queue_download".into(),
                quality: item.quality.clone(),
                atmos_filter: item.atmos_filter.clone(),
                url: format!("album/{}", a.id),
                loading: false,
                error: false,
                retry_count: None,
                network_error: None,
                rate_limited: None,
                rate_limit_retry_at: None,
                skipped: None,
                error_stage: None,
                source: Some("tidarr".into()),
                progress: None,
            })
            .collect();
        self.add_front(items).await;
        Ok(n)
    }

    async fn post_process(self: Arc<Self>, id: String) {
        let dir = self.paths.item_processing_dir(&id);
        let Some(item) = self.state.lock().await.items.iter().find(|i| i.id == id).cloned() else { return };
        let was_error = item.error_stage.as_deref() == Some("download");
        let script_item = crate::scripts::ScriptItem { kind: item.kind.clone(), url: item.url.clone(), title: item.title.clone() };
        let logger = |l: String| {
            let q = self.clone();
            let id = id.clone();
            async move { q.add_log(&id, l, false).await }
        };
        self.add_log(&id, "---------------------".into(), false).await;
        self.add_log(&id, "⚙️ POST PROCESSING".into(), false).await;
        self.add_log(&id, "---------------------".into(), false).await;
        if was_error {
            self.add_log(&id, "⚠️ An error occurred while downloading. Rescuing downloaded files...".into(), false).await;
        }
        if !has_files(&dir) {
            self.add_log(&id, "⚠️ No file to process (everything already exists in your library).".into(), false).await;
            self.update(&id, |it| {
                it.status = if was_error { "error".into() } else { "finished".into() };
                it.skipped = Some(!was_error);
                it.loading = false;
            })
            .await;
            self.after_done(&id).await;
            return;
        }
        crate::scripts::run_custom_script(&self.paths.root, &dir, &script_item, logger).await;
        let library = self.config.read().await.download.download_path();
        let folders: Vec<PathBuf> =
            std::fs::read_dir(&dir).map(|rd| rd.flatten().map(|e| library.join(e.file_name())).collect()).unwrap_or_default();
        self.add_log(&id, format!("🕖 Moving files to {} ...", library.display()), false).await;
        let src = dir.clone();
        let dst = library.clone();
        let moved = tokio::task::spawn_blocking(move || {
            remove_partials(&src);
            move_merge(&src, &dst)
        })
        .await;
        let report = match moved {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("post-processing task: {e}");
                MoveReport { moved: 0, failed: vec![(PathBuf::new(), std::io::Error::other(e.to_string()))] }
            }
        };
        let mut moved = report.moved;
        let mut failed: Vec<(String, String)> =
            report.failed.iter().map(|(p, e)| (p.to_string_lossy().replace('\\', "/"), e.to_string())).collect();

        // Android lets apps write to SD cards only through its folder access,
        // which only the Android app (not this engine) can use.
        if !failed.is_empty() && report.denied() && cfg!(target_os = "android") {
            self.add_log(
                &id,
                format!(
                    "🔄 Android won't let Tidepool write {} file(s) there directly. Copying them with Android's SD card access…",
                    failed.len()
                ),
                false,
            )
            .await;
            match self.handoff(&id, &dir, &library).await {
                Some(r) => {
                    moved += r.moved;
                    match r.error.as_deref() {
                        Some("no_access") => {
                            self.add_log(&id, "❌ Tidepool may not write to this SD card yet.".into(), false).await;
                            self.add_log(
                                &id,
                                "ℹ️ Open Settings › On this phone › SD card access, tap Allow and pick the SD card, then tap Retry post processing.".into(),
                                false,
                            )
                            .await;
                        }
                        Some(e) => self.add_log(&id, format!("❌ Copying to the SD card failed: {e}"), false).await,
                        None => {}
                    }
                    failed = r.failed.into_iter().map(|f| (f.file, f.error)).collect();
                    if failed.is_empty() && r.error.is_some() {
                        failed = list_files(&dir).iter().map(|p| (p.to_string_lossy().into_owned(), "not copied".into())).collect();
                    }
                }
                None => {
                    self.add_log(&id, "❌ The Tidepool app did not answer. Open it, then tap Retry post processing.".into(), false).await
                }
            }
        }

        if failed.is_empty() {
            self.add_log(&id, format!("✅ Moved {moved} file(s) to the library"), false).await;
            let _ = tokio::fs::remove_dir_all(&dir).await;
            crate::scripts::run_post_script(&self.paths.root, &library, &folders, &script_item, logger).await;
            self.add_log(&id, "---------------------".into(), false).await;
            self.add_log(&id, "✅ Post processing complete.".into(), false).await;
            self.update(&id, |it| {
                it.status = if was_error { "error".into() } else { "finished".into() };
                it.error = was_error;
                it.loading = false;
            })
            .await;
        } else {
            let d = dir.clone();
            let _ = tokio::task::spawn_blocking(move || remove_empty_dirs(&d)).await;
            if moved > 0 {
                self.add_log(&id, format!("✅ Moved {moved} file(s) to the library"), false).await;
            }
            self.add_log(&id, format!("❌ Error moving files: {} file(s) could not be moved", failed.len()), false).await;
            for (file, e) in failed.iter().take(5) {
                self.add_log(&id, format!("↳ {file}: {e}"), false).await;
            }
            if failed.len() > 5 {
                self.add_log(&id, format!("↳ … and {} more", failed.len() - 5), false).await;
            }
            self.add_log(&id, format!("ℹ️ Keeping them in {} — use Retry post processing once fixed.", dir.display()), false).await;
            self.update(&id, |it| {
                it.status = "error".into();
                it.error = true;
                it.loading = false;
                if !was_error {
                    it.error_stage = Some("post_processing".into());
                }
            })
            .await;
        }
        self.after_done(&id).await;
    }

    /// Hand-offs waiting for the Android app: `[{ id, dir, library }]`.
    /// Listing them marks them taken.
    pub fn handoffs(&self) -> Vec<serde_json::Value> {
        let mut map = self.handoffs.lock().unwrap();
        map.iter_mut()
            .filter(|(_, h)| h.tx.is_some())
            .map(|(id, h)| {
                h.taken = true;
                serde_json::json!({ "id": id, "dir": h.dir, "library": h.library })
            })
            .collect()
    }

    /// The Android app finished copying a hand-off.
    pub fn finish_handoff(&self, id: &str, result: HandoffResult) -> bool {
        let tx = self.handoffs.lock().unwrap().get_mut(id).and_then(|h| h.tx.take());
        match tx {
            Some(tx) => tx.send(result).is_ok(),
            None => false,
        }
    }

    /// Ask the Android app to copy what is left in `dir` into `library`, and
    /// wait for its answer. None when the app never picked it up.
    async fn handoff(&self, id: &str, dir: &Path, library: &Path) -> Option<HandoffResult> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        self.handoffs
            .lock()
            .unwrap()
            .insert(id.to_string(), Handoff { dir: dir.to_path_buf(), library: library.to_path_buf(), taken: false, tx: Some(tx) });
        let mut waited = Duration::ZERO;
        let result = loop {
            match tokio::time::timeout(Duration::from_secs(15), &mut rx).await {
                Ok(r) => break r.ok(),
                Err(_) => {
                    waited += Duration::from_secs(15);
                    let taken = self.handoffs.lock().unwrap().get(id).is_some_and(|h| h.taken);
                    // The app looks every few seconds; copying itself may take a while.
                    if (!taken && waited >= Duration::from_secs(60)) || waited >= Duration::from_secs(3 * 3600) {
                        break None;
                    }
                }
            }
        };
        self.handoffs.lock().unwrap().remove(id);
        result
    }

    async fn after_done(&self, id: &str) {
        self.history.add(id).await;
        self.process().await;
    }

    async fn clean_folder(&self, id: &str) {
        let dir = self.paths.item_processing_dir(id);
        if dir.exists() {
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
    }
}

/// Delete half-written files (`.part` downloads, `.tmp.flac` conversions) under `dir`.
pub fn remove_partials(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            remove_partials(&p);
        } else {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.ends_with(".part") || name.ends_with(".tmp.flac") {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// Tidarr: keep one album per title, preferring the explicit version.
pub fn dedupe_albums(albums: Vec<Album>) -> Vec<Album> {
    let mut seen = HashSet::new();
    let mut by_title: Vec<(String, Album)> = vec![];
    for a in albums {
        if !seen.insert(a.id) {
            continue;
        }
        let key = a.title.trim().to_lowercase();
        match by_title.iter_mut().find(|(k, _)| *k == key) {
            Some((_, kept)) => {
                if a.explicit == Some(true) && kept.explicit != Some(true) {
                    *kept = a;
                }
            }
            None => by_title.push((key, a)),
        }
    }
    by_title.into_iter().map(|(_, a)| a).collect()
}

pub fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut rd| rd.next().is_some()).unwrap_or(false)
}

/// What [`move_merge`] did: files that could not be moved stay where they were.
#[derive(Debug, Default)]
pub struct MoveReport {
    pub moved: usize,
    /// Path relative to the source folder, and why it failed.
    pub failed: Vec<(PathBuf, std::io::Error)>,
}

impl MoveReport {
    /// True when Android refused the writes (SD cards without folder access).
    pub fn denied(&self) -> bool {
        self.failed.iter().any(|(_, e)| is_denied(e))
    }
}

pub fn is_denied(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem)
}

/// Move every file under `src` into `dst`, merging folders and replacing files.
/// Falls back to copy + delete across drives. Keeps going after a file fails:
/// the ones that failed stay in `src`.
pub fn move_merge(src: &Path, dst: &Path) -> MoveReport {
    let mut report = MoveReport::default();
    move_merge_into(src, dst, Path::new(""), &mut report);
    report
}

fn move_merge_into(src: &Path, dst: &Path, rel: &Path, report: &mut MoveReport) {
    let rd = match std::fs::read_dir(src) {
        Ok(rd) => rd,
        Err(e) => {
            report.failed.push((rel.to_path_buf(), e));
            return;
        }
    };
    if let Err(e) = std::fs::create_dir_all(dst) {
        // Every file below fails the same way: list them so they can be handed on.
        for entry in rd.flatten() {
            let r = rel.join(entry.file_name());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                move_merge_into(&entry.path(), &dst.join(entry.file_name()), &r, report);
            } else {
                report.failed.push((r, std::io::Error::new(e.kind(), format!("creating {}: {e}", dst.display()))));
            }
        }
        return;
    }
    for entry in rd.flatten() {
        let from = entry.path();
        let to: PathBuf = dst.join(entry.file_name());
        let r = rel.join(entry.file_name());
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            move_merge_into(&from, &to, &r, report);
            let _ = std::fs::remove_dir(&from);
        } else {
            match move_file(&from, &to) {
                Ok(()) => report.moved += 1,
                Err(e) => report.failed.push((r, e)),
            }
        }
    }
}

fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_file(from, to).map_err(|e| std::io::Error::new(e.kind(), format!("writing {}: {e}", to.display())))?;
    std::fs::remove_file(from)
}

/// Remove empty folders under `dir` (not `dir` itself).
fn remove_empty_dirs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty_dirs(&e.path());
            let _ = std::fs::remove_dir(e.path());
        }
    }
}

/// Every file under `dir`, relative to it.
pub fn list_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let r = rel.join(e.file_name());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&e.path(), &r, out);
            } else {
                out.push(r);
            }
        }
    }
    let mut out = vec![];
    walk(dir, Path::new(""), &mut out);
    out.sort();
    out
}

/// Copy with 1 MiB writes. Android's shared storage (Music folders, SD
/// cards) goes through a user-space file system where the small writes of a
/// plain copy are slow.
fn copy_file(from: &Path, to: &Path) -> std::io::Result<u64> {
    use std::io::{Read, Write};
    let mut src = std::fs::File::open(from)?;
    let mut dst = std::fs::File::create(to)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
        total += n as u64;
    }
    dst.sync_all()?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_hold_keeps_downloads_waiting() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let http = reqwest::Client::new();
        let paths = Paths::new(dir.path().to_path_buf());
        paths.ensure().unwrap();
        let auth = crate::auth::AuthStore::load(paths.auth_json.clone(), http.clone());
        let api = TidalApi::new(http.clone(), auth);
        let history = Arc::new(crate::history::History::load(paths.history_file.clone(), false));
        let q = Queue::new(paths, api, http, Arc::new(RwLock::new(TiddlConfig::default())), history);

        q.set_hold(Some("Waiting for Wi-Fi".into())).await;
        let item: Item = serde_json::from_value(serde_json::json!({"id": "1", "type": "album", "url": "1"})).unwrap();
        q.add(item).await;
        assert_eq!(q.items().await[0].status, "queue_download");
        assert_eq!(q.status().await["hold"], "Waiting for Wi-Fi");

        q.set_hold(None).await;
        assert_ne!(q.items().await[0].status, "queue_download");
        assert!(q.status().await["hold"].is_null());
    }

    #[test]
    fn partial_files_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("Artist");
        std::fs::create_dir_all(&sub).unwrap();
        for f in ["Done.flac", "Half.flac.part", "Song.tmp.flac", "Video.ts"] {
            std::fs::write(sub.join(f), b"x").unwrap();
        }
        remove_partials(dir.path());
        let mut left: Vec<String> = std::fs::read_dir(&sub).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        left.sort();
        assert_eq!(left, vec!["Done.flac", "Video.ts"]);
    }

    #[test]
    fn item_accepts_numeric_ids_and_parses_urls() {
        let it: Item = serde_json::from_value(serde_json::json!({
            "id": 123, "type": "album", "status": "queue_download", "url": "http://www.tidal.com/album/456"
        }))
        .unwrap();
        assert_eq!(it.id, "123");
        assert_eq!(it.resource_id(), "456");
        let v: Item = serde_json::from_value(serde_json::json!({"id": "9", "type": "video", "status": "x", "url": "9"})).unwrap();
        assert_eq!(v.resource_id(), "9");
        let p: Item = serde_json::from_value(
            serde_json::json!({"id": "u-1", "type": "playlist", "status": "x", "url": "https://tidal.com/browse/playlist/u-1"}),
        )
        .unwrap();
        assert_eq!(p.resource_id(), "u-1");
    }

    #[test]
    fn merge_keeps_going_and_keeps_what_failed() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("A")).unwrap();
        std::fs::create_dir_all(src.path().join("B")).unwrap();
        std::fs::write(src.path().join("A/1.flac"), b"a").unwrap();
        std::fs::write(src.path().join("B/2.flac"), b"b").unwrap();
        // "A" can't become a folder in the library: a file has that name.
        std::fs::write(dst.path().join("A"), b"in the way").unwrap();
        let r = move_merge(src.path(), dst.path());
        assert_eq!(r.moved, 1);
        assert_eq!(r.failed.len(), 1);
        assert_eq!(r.failed[0].0, PathBuf::from("A/1.flac"));
        assert!(src.path().join("A/1.flac").exists());
        assert!(dst.path().join("B/2.flac").exists());
        assert_eq!(list_files(src.path()), vec![PathBuf::from("A/1.flac")]);
    }

    #[test]
    fn merge_moves_into_existing_library() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("A/B")).unwrap();
        std::fs::write(src.path().join("A/B/1.flac"), b"new").unwrap();
        std::fs::create_dir_all(dst.path().join("A/B")).unwrap();
        std::fs::write(dst.path().join("A/B/1.flac"), b"old").unwrap();
        std::fs::write(dst.path().join("A/B/2.flac"), b"keep").unwrap();
        let r = move_merge(src.path(), dst.path());
        assert_eq!(r.moved, 1);
        assert!(r.failed.is_empty());
        assert_eq!(std::fs::read(dst.path().join("A/B/1.flac")).unwrap(), b"new");
        assert!(dst.path().join("A/B/2.flac").exists());
        assert!(!has_files(src.path()));
    }

    #[test]
    fn dedupe_prefers_explicit() {
        let a = |id, t: &str, e| Album { id, title: t.into(), explicit: Some(e), ..Default::default() };
        let out = dedupe_albums(vec![a(1, "X", false), a(2, "x ", true), a(3, "Y", false), a(1, "X", false)]);
        assert_eq!(out.iter().map(|a| a.id).collect::<Vec<_>>(), vec![2, 3]);
    }
}
