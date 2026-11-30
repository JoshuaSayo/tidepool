//! Download history (Tidarr `ENABLE_HISTORY`): ids of items already downloaded,
//! so the UI can mark them. Stored as a JSON array in `history.json`.

use std::collections::HashSet;
use std::path::PathBuf;

use tokio::sync::Mutex;

#[derive(Default)]
struct Inner {
    list: Vec<String>,
    set: HashSet<String>,
}

pub struct History {
    path: PathBuf,
    enabled: bool,
    inner: Mutex<Inner>,
}

fn read_file(path: &PathBuf) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else { return vec![] };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return vec![] };
    let values: Vec<serde_json::Value> = match v {
        serde_json::Value::Array(a) => a,
        // node-json-db can leave a numeric-keyed object behind
        serde_json::Value::Object(o) => o.into_iter().map(|(_, v)| v).collect(),
        _ => vec![],
    };
    values
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::String(s) => Some(s),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect()
}

impl History {
    pub fn load(path: PathBuf, enabled: bool) -> Self {
        let mut inner = Inner::default();
        if enabled {
            for id in read_file(&path) {
                if inner.set.insert(id.clone()) {
                    inner.list.push(id);
                }
            }
            tracing::info!("History loaded ({} items)", inner.list.len());
        }
        Self { path, enabled, inner: Mutex::new(inner) }
    }

    async fn save(&self, inner: &Inner) {
        let text = serde_json::to_string(&inner.list).unwrap_or_else(|_| "[]".into());
        if let Err(e) = tokio::fs::write(&self.path, text).await {
            tracing::warn!("saving history: {e}");
        }
    }

    pub async fn add(&self, id: &str) {
        if !self.enabled {
            return;
        }
        let mut inner = self.inner.lock().await;
        if inner.set.insert(id.to_string()) {
            inner.list.push(id.to_string());
            self.save(&inner).await;
        }
    }

    pub async fn list(&self) -> Vec<String> {
        self.inner.lock().await.list.clone()
    }

    pub async fn flush(&self) {
        if !self.enabled {
            return;
        }
        let mut inner = self.inner.lock().await;
        inner.list.clear();
        inner.set.clear();
        self.save(&inner).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn adds_once_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let h = History::load(path.clone(), true);
        h.add("1").await;
        h.add("1").await;
        h.add("2").await;
        assert_eq!(h.list().await, vec!["1", "2"]);
        let again = History::load(path, true);
        assert_eq!(again.list().await, vec!["1", "2"]);
        again.flush().await;
        assert!(again.list().await.is_empty());
    }

    #[test]
    fn reads_object_form() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.json");
        std::fs::write(&path, r#"{"0":"5","1":6}"#).unwrap();
        assert_eq!(read_file(&path), vec!["5", "6"]);
    }
}
