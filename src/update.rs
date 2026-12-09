//! Updates: Tidepool checks its GitHub releases a minute after starting and
//! then every 6 hours.
//!
//! On a PC, with "Update automatically" on (the default), it downloads the new
//! program once nothing is downloading, checks it against the SHA-256 GitHub
//! publishes for it, swaps it in next to the old one (kept as `.old`) and
//! restarts. On Android the program lives inside the app, so this only reports
//! the new APK: the app downloads it and opens Android's installer.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use ring::digest::{Context as Sha, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use crate::queue::Queue;

const LATEST: &str = "https://api.github.com/repos/JoshuaSayo/tidepool/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/JoshuaSayo/tidepool/releases/latest";
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// The release file for this build, if there is one.
fn asset_name() -> Option<&'static str> {
    if cfg!(target_os = "android") {
        Some("tidepool-android.apk")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("tidepool-windows-x64.exe")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("tidepool-linux-x64")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("tidepool-macos-arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("tidepool-macos-x64")
    } else {
        None
    }
}

/// Whether this build replaces itself (not on Android, where the app does it).
fn self_install() -> bool {
    !cfg!(target_os = "android") && std::env::var_os("TIDEPOOL_NO_SELF_UPDATE").is_none()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    auto: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self { auto: true }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Latest {
    pub version: String,
    pub notes: String,
    pub page: String,
    /// Download URL of this build's file.
    pub url: Option<String>,
    pub size: u64,
    /// Hex SHA-256 from GitHub, when it gives one.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    checked_at: i64,
    latest: Option<Latest>,
    error: Option<String>,
    /// What is happening now: "downloading", "installing", "waiting" (for
    /// downloads to finish) or empty.
    activity: String,
}

pub struct Updater {
    file: PathBuf,
    saved: Mutex<Saved>,
    state: Mutex<State>,
    http: reqwest::Client,
    queue: Arc<Queue>,
    /// Address and arguments to restart with.
    restart_args: Vec<String>,
    busy: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// `v1.2.3` / `1.2.3-beta` → (1, 2, 3); missing parts are 0.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    let patch = parts.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

impl Updater {
    pub fn load(file: PathBuf, http: reqwest::Client, queue: Arc<Queue>, restart_args: Vec<String>) -> Arc<Self> {
        let saved = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Arc::new(Self { file, saved: Mutex::new(saved), state: Default::default(), http, queue, restart_args, busy: Default::default() })
    }

    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            loop {
                me.check_and_maybe_install().await;
                tokio::time::sleep(CHECK_EVERY).await;
            }
        });
    }

    fn auto(&self) -> bool {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).auto
    }

    pub fn set_auto(&self, on: bool) {
        let mut s = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        s.auto = on;
        if let Ok(text) = serde_json::to_string_pretty(&*s) {
            let _ = std::fs::write(&self.file, text);
        }
    }

    fn set_activity(&self, a: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).activity = a.into();
    }

    pub fn status(&self) -> Value {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let available = st.latest.as_ref().is_some_and(|l| is_newer(&l.version, CURRENT) && l.url.is_some());
        json!({
            "current": CURRENT,
            "auto": self.auto(),
            "selfInstall": self_install(),
            "android": cfg!(target_os = "android"),
            "available": available,
            "latest": st.latest,
            "checkedAt": st.checked_at,
            "error": st.error,
            "activity": st.activity,
        })
    }

    /// Ask GitHub for the latest release.
    pub async fn check(&self) -> Result<Option<Latest>> {
        let res = self
            .http
            .get(LATEST)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .timeout(Duration::from_secs(30))
            .send()
            .await;
        let result: Result<Option<Latest>> = async {
            let res = res?;
            if res.status().as_u16() == 404 {
                return Ok(None);
            }
            let rel: GhRelease = res.error_for_status()?.json().await?;
            if rel.draft || rel.prerelease {
                return Ok(None);
            }
            let asset = asset_name().and_then(|n| rel.assets.iter().find(|a| a.name == n));
            Ok(Some(Latest {
                version: rel.tag_name.trim_start_matches('v').to_string(),
                notes: rel.body.unwrap_or_default().chars().take(4000).collect(),
                page: if rel.html_url.is_empty() { RELEASES_PAGE.into() } else { rel.html_url },
                url: asset.map(|a| a.browser_download_url.clone()),
                size: asset.map(|a| a.size).unwrap_or(0),
                sha256: asset.and_then(|a| a.digest.as_deref()).and_then(|d| d.strip_prefix("sha256:")).map(str::to_lowercase),
            }))
        }
        .await;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.checked_at = crate::auth::now();
        match &result {
            Ok(l) => {
                st.latest = l.clone();
                st.error = None;
            }
            Err(e) => st.error = Some(format!("Could not check for updates: {e}")),
        }
        result
    }

    async fn check_and_maybe_install(self: &Arc<Self>) {
        let latest = match self.check().await {
            Ok(Some(l)) => l,
            Ok(None) => return,
            Err(e) => {
                tracing::info!("Update check failed: {e:#}");
                return;
            }
        };
        if !is_newer(&latest.version, CURRENT) {
            return;
        }
        tracing::info!("⬆️ Tidepool {} is available (this is {CURRENT})", latest.version);
        if self.auto() && self_install() {
            if let Err(e) = self.install(false).await {
                tracing::warn!("Update failed: {e:#}");
            }
        }
    }

    /// Download, check and swap in the new version, then restart. Waits for
    /// downloads to finish unless `now`.
    pub async fn install(self: &Arc<Self>, now: bool) -> Result<()> {
        let r = self.install_inner(now).await;
        if let Err(e) = &r {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).error = Some(format!("Update failed: {e:#}"));
        }
        r
    }

    async fn install_inner(self: &Arc<Self>, now: bool) -> Result<()> {
        if !self_install() {
            bail!("This build doesn't update itself");
        }
        let Ok(_guard) = self.busy.try_lock() else { return Ok(()) };
        let latest = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest
            .clone()
            .filter(|l| is_newer(&l.version, CURRENT))
            .ok_or_else(|| anyhow!("No newer version found"))?;
        let url = latest.url.clone().ok_or_else(|| anyhow!("The release has no file for this computer"))?;
        let exe = std::env::current_exe().context("finding the program file")?;
        let dir = exe.parent().ok_or_else(|| anyhow!("program folder"))?.to_path_buf();
        let new_path = dir.join(format!(".tidepool-update-{}", latest.version));

        self.set_activity("downloading");
        let result = self.download(&url, &new_path, latest.sha256.as_deref()).await;
        if let Err(e) = result {
            self.set_activity("");
            let _ = tokio::fs::remove_file(&new_path).await;
            return Err(e);
        }
        if !now {
            self.set_activity("waiting");
            while self.queue.is_busy().await {
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
        }
        self.set_activity("installing");
        if let Err(e) = swap_in(&exe, &new_path) {
            self.set_activity("");
            let _ = std::fs::remove_file(&new_path);
            return Err(e);
        }
        tracing::info!("⬆️ Updated to Tidepool {}: restarting", latest.version);
        restart(&exe, &self.restart_args);
        Ok(())
    }

    async fn download(&self, url: &str, to: &Path, sha256: Option<&str>) -> Result<()> {
        let res = self.http.get(url).timeout(Duration::from_secs(600)).send().await?.error_for_status()?;
        let mut file = tokio::fs::File::create(to).await.with_context(|| format!("writing {}", to.display()))?;
        let mut hash = Sha::new(&SHA256);
        let mut stream = res.bytes_stream();
        let mut size = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            hash.update(&chunk);
            size += chunk.len() as u64;
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);
        if size < 1024 * 1024 {
            bail!("The download is too small ({size} bytes)");
        }
        let got: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if let Some(want) = sha256 {
            if got != want {
                bail!("The download is damaged (SHA-256 {got}, expected {want})");
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }
}

/// Put `new` where `exe` is. A running program can't be overwritten on
/// Windows, but it can be renamed: the old one becomes `tidepool.exe.old`.
fn swap_in(exe: &Path, new: &Path) -> Result<()> {
    let old = exe.with_extension(if cfg!(windows) { "exe.old" } else { "old" });
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).with_context(|| format!("moving {} aside", exe.display()))?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(anyhow!("putting the new version in place: {e}"));
    }
    Ok(())
}

/// Start the new program and end this one. The new one waits for the port.
fn restart(exe: &Path, args: &[String]) {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).arg("--no-browser").env("TIDEPOOL_RESTARTED", "1");
    match cmd.spawn() {
        Ok(_) => {
            std::thread::sleep(Duration::from_millis(300));
            std::process::exit(0);
        }
        Err(e) => tracing::error!("Could not start the new version ({e}). Start Tidepool again by hand."),
    }
}

/// Remove what an earlier update left behind.
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension(if cfg!(windows) { "exe.old" } else { "old" });
        if old.exists() {
            let _ = std::fs::remove_file(&old);
        }
        if let Some(dir) = exe.parent() {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with(".tidepool-update-") {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert_eq!(parse_version("v1.2.3-beta.1"), Some((1, 2, 3)));
    }

    #[test]
    fn swap_keeps_old_copy() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(if cfg!(windows) { "tidepool.exe" } else { "tidepool" });
        let new = dir.path().join(".tidepool-update-9.9.9");
        std::fs::write(&exe, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        swap_in(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert!(!new.exists());
        let old = exe.with_extension(if cfg!(windows) { "exe.old" } else { "old" });
        assert_eq!(std::fs::read(old).unwrap(), b"old");
    }

    #[test]
    fn this_platform_has_a_release_file() {
        assert!(asset_name().is_some());
    }
}
