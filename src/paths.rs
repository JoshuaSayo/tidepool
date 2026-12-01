//! Where Tidepool keeps its files.
//!
//! Everything lives under one data folder so the app stays portable: by default
//! `tidepool-data` next to the executable, or the folder given with
//! `--data-dir` / `TIDEPOOL_DATA`. The layout mirrors Tidarr's `/shared`
//! volume, so an existing Tidarr config folder can be reused as-is.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
    /// Folder holding tiddl's `config.toml` and `auth.json` (same layout as tiddl).
    pub tiddl_dir: PathBuf,
    pub config_toml: PathBuf,
    pub auth_json: PathBuf,
    /// Temporary download folder, one sub-folder per queue item.
    pub processing: PathBuf,
    pub queue_file: PathBuf,
    pub history_file: PathBuf,
    pub sync_file: PathBuf,
    pub custom_css: PathBuf,
    pub api_key_file: PathBuf,
}

impl Paths {
    pub fn new(root: PathBuf) -> Self {
        let tiddl_dir = root.join(".tiddl");
        Self {
            config_toml: tiddl_dir.join("config.toml"),
            auth_json: tiddl_dir.join("auth.json"),
            tiddl_dir,
            processing: root.join(".processing"),
            queue_file: root.join("queue.json"),
            history_file: root.join("history.json"),
            sync_file: root.join("sync_list.json"),
            custom_css: root.join("custom.css"),
            api_key_file: root.join(".api-key"),
            root,
        }
    }

    /// Default data folder: `tidepool-data` beside the executable.
    pub fn default_root() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("tidepool-data")
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.tiddl_dir)?;
        std::fs::create_dir_all(&self.processing)?;
        Ok(())
    }

    pub fn item_processing_dir(&self, item_id: &str) -> PathBuf {
        self.processing.join(sanitize_id(item_id))
    }
}

/// Queue item ids come from the browser; keep them safe to use as a folder name.
pub fn sanitize_id(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Expand a leading `~` to the user's home folder.
pub fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    } else if p == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    }
    PathBuf::from(p)
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_folder_safe() {
        assert_eq!(sanitize_id("../../etc"), "______etc");
        assert_eq!(sanitize_id("abc-123_x"), "abc-123_x");
    }
}
