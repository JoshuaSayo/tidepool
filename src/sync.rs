//! Watched playlists, mixes and favorites (Tidarr "sync list"): re-queued on a
//! cron schedule (`SYNC_CRON_EXPRESSION`, default every day at 03:00) so new
//! tracks get downloaded. Existing files are skipped by the downloader.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::queue::{Item, Queue};

pub const DEFAULT_CRON: &str = "0 3 * * *";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncItem {
    #[serde(deserialize_with = "crate::queue::id_from_any")]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}

pub struct SyncList {
    path: PathBuf,
    list: Mutex<Vec<SyncItem>>,
    queue: Arc<Queue>,
    cron_task: Mutex<Option<JoinHandle<()>>>,
}

/// The cron expression from the environment, cleaned of quotes, or the default.
pub fn cron_expression() -> String {
    let raw = std::env::var("SYNC_CRON_EXPRESSION").unwrap_or_default();
    let expr = raw.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
    if expr.is_empty() {
        return DEFAULT_CRON.into();
    }
    if croner::Cron::from_str(&expr).is_err() {
        tracing::error!("[SYNC] Invalid cron expression \"{expr}\". Using default: {DEFAULT_CRON}");
        return DEFAULT_CRON.into();
    }
    expr
}

impl SyncList {
    pub fn load(path: PathBuf, queue: Arc<Queue>) -> Arc<Self> {
        let list: Vec<SyncItem> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Arc::new(Self { path, list: Mutex::new(list), queue, cron_task: Mutex::new(None) })
    }

    async fn save(&self, list: &[SyncItem]) -> Result<()> {
        tokio::fs::write(&self.path, serde_json::to_string_pretty(list)?).await?;
        Ok(())
    }

    pub async fn list(&self) -> Vec<SyncItem> {
        self.list.lock().await.clone()
    }

    pub async fn add(&self, item: SyncItem) -> Result<()> {
        let mut list = self.list.lock().await;
        if list.iter().any(|i| i.id == item.id) {
            return Ok(());
        }
        list.push(item);
        self.save(&list).await
    }

    pub async fn remove(&self, id: &str) -> Result<()> {
        let mut list = self.list.lock().await;
        list.retain(|i| i.id != id);
        self.save(&list).await
    }

    pub async fn remove_all(&self) -> Result<()> {
        let mut list = self.list.lock().await;
        list.clear();
        self.save(&list).await
    }

    pub async fn toggle(&self, id: &str) -> Result<bool> {
        let mut list = self.list.lock().await;
        let item = list.iter_mut().find(|i| i.id == id).ok_or_else(|| anyhow!("Sync item {id} not found"))?;
        let paused = !item.paused.unwrap_or(false);
        item.paused = Some(paused);
        self.save(&list).await?;
        Ok(paused)
    }

    /// Queue every watched item that is not paused or already in progress.
    pub async fn run(&self) {
        let items = self.list().await;
        if items.is_empty() {
            return;
        }
        tracing::info!("[SYNC] Synchronising {} item(s)", items.len());
        for el in items {
            if el.paused.unwrap_or(false) {
                continue;
            }
            if let Some(existing) = self.queue.get_item(&el.id).await {
                if matches!(existing.status.as_str(), "processing" | "download" | "queue_download") {
                    continue;
                }
            }
            let item: Item = match serde_json::from_value(serde_json::json!({
                "id": el.id,
                "artist": el.artist.clone().unwrap_or_default(),
                "title": el.title,
                "type": el.kind,
                "quality": el.quality,
                "status": "queue_download",
                "loading": true,
                "error": false,
                "url": el.url,
            })) {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!("[SYNC] skipping {}: {e}", el.id);
                    continue;
                }
            };
            self.queue.add(item).await;
            let mut list = self.list.lock().await;
            if let Some(i) = list.iter_mut().find(|i| i.id == el.id) {
                i.last_update = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            }
            let _ = self.save(&list).await;
        }
    }

    /// (Re)start the cron schedule.
    pub async fn start_cron(self: &Arc<Self>) {
        let expr = cron_expression();
        let cron = match croner::Cron::from_str(&expr) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("[SYNC] {e}");
                return;
            }
        };
        let me = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            loop {
                let now = chrono::Local::now();
                let Ok(next) = cron.find_next_occurrence(&now, false) else { return };
                // Wait in short steps against the wall clock: on a phone, the
                // timer clock stops while it sleeps, so one long sleep would
                // fire hours late.
                while chrono::Local::now() < next {
                    let left = (next - chrono::Local::now()).to_std().unwrap_or_default();
                    tokio::time::sleep(left.min(std::time::Duration::from_secs(60))).await;
                }
                let Some(me) = me.upgrade() else { return };
                me.run().await;
                // Avoid firing twice within the same second
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        if let Some(old) = self.cron_task.lock().await.replace(task) {
            old.abort();
        }
        tracing::info!("🕖 [SYNC] Scheduled sync with cron expression \"{expr}\"");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_item_roundtrip() {
        let json = r#"{"id":123,"title":"Mix","url":"mix/abc","type":"mix","quality":"high"}"#;
        let it: SyncItem = serde_json::from_str(json).unwrap();
        assert_eq!(it.id, "123");
        let back = serde_json::to_value(&it).unwrap();
        assert_eq!(back["type"], "mix");
        assert!(back.get("paused").is_none());
    }

    #[test]
    fn default_cron_parses() {
        assert!(croner::Cron::from_str(DEFAULT_CRON).is_ok());
    }
}
