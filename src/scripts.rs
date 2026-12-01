//! Optional user scripts, like Tidarr's `custom-script.sh` and
//! `custom-post-script.sh`.
//!
//! Put a script named `custom-script` (runs in the item's download folder,
//! before files move to the library) or `custom-post-script` (runs in the
//! library afterwards) in the data folder. On Windows `.ps1`, `.cmd` and
//! `.bat` work, plus `.sh` when a `sh` is on the PATH (Git for Windows).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Values passed to scripts as environment variables (Tidarr names).
#[derive(Debug, Clone, Default)]
pub struct ScriptItem {
    pub kind: String,
    pub url: String,
    pub title: String,
}

fn extensions() -> &'static [&'static str] {
    if cfg!(windows) {
        &["ps1", "cmd", "bat", "sh"]
    } else {
        &["sh"]
    }
}

pub fn find_script(dir: &Path, name: &str) -> Option<PathBuf> {
    extensions().iter().map(|ext| dir.join(format!("{name}.{ext}"))).find(|p| p.is_file())
}

fn command_for(script: &Path) -> Command {
    let ext = script.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut cmd = match ext.as_str() {
        "ps1" => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]).arg(script);
            c
        }
        "cmd" | "bat" => {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(script);
            c
        }
        _ => {
            let mut c = Command::new("sh");
            c.arg(script);
            c
        }
    };
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    cmd
}

/// Run `script`, sending each output line to `log`. Never fails: problems are logged.
pub async fn run_script<F, Fut>(script: &Path, cwd: &Path, env: &[(&str, String)], prefix: &str, name: &str, log: F)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = ()>,
{
    log(format!("🕖 [TIDEPOOL] Executing {name}...")).await;
    let mut cmd = command_for(script);
    cmd.current_dir(cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            log(format!("❌ [TIDEPOOL] Failed to execute {name}: {e}")).await;
            return;
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    if let Some(out) = child.stdout.take() {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = tx.send(l);
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = tx.send(l);
            }
        });
    }
    drop(tx);
    while let Some(line) = rx.recv().await {
        let line = line.trim().to_string();
        if !line.is_empty() {
            log(format!("🤖 [{prefix}] {line}")).await;
        }
    }
    match child.wait().await {
        Ok(s) if s.success() => log(format!("✅ [TIDEPOOL] {name} executed successfully")).await,
        Ok(s) => log(format!("⚠️ [TIDEPOOL] {name} exited with code {}", s.code().unwrap_or(-1))).await,
        Err(e) => log(format!("❌ [TIDEPOOL] {name} error: {e}")).await,
    }
}

/// `custom-script`: runs in the item's download folder before the move.
pub async fn run_custom_script<F, Fut>(root: &Path, processing_dir: &Path, item: &ScriptItem, log: F)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = ()>,
{
    let Some(script) = find_script(root, "custom-script") else { return };
    let env = [
        ("PROCESSING_PATH", processing_dir.display().to_string()),
        ("ITEM_TYPE", item.kind.clone()),
        ("ITEM_URL", item.url.clone()),
        ("ITEM_NAME", item.title.clone()),
    ];
    run_script(&script, processing_dir, &env, "CUSTOM SCRIPT", "custom script", log).await;
}

/// `custom-post-script`: runs in the library after the move.
pub async fn run_post_script<F, Fut>(root: &Path, library: &Path, folders_moved: &[PathBuf], item: &ScriptItem, log: F)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = ()>,
{
    let Some(script) = find_script(root, "custom-post-script") else { return };
    let folders: Vec<String> = folders_moved.iter().map(|p| p.display().to_string()).collect();
    let env = [
        ("DESTINATION_PATH", library.display().to_string()),
        ("FOLDERS_MOVED", folders.join(",")),
        ("ITEM_TYPE", item.kind.clone()),
        ("ITEM_URL", item.url.clone()),
        ("ITEM_NAME", item.title.clone()),
    ];
    run_script(&script, library, &env, "POST SCRIPT", "custom post-script", log).await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn runs_script_and_captures_output() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("custom-post-script.sh"), "echo \"moved $ITEM_NAME\"\n").unwrap();
        let logs = Arc::new(Mutex::new(Vec::<String>::new()));
        let l2 = logs.clone();
        let item = ScriptItem { kind: "album".into(), url: "album/1".into(), title: "Record".into() };
        run_post_script(dir.path(), dir.path(), &[], &item, move |l| {
            let l2 = l2.clone();
            async move { l2.lock().unwrap().push(l) }
        })
        .await;
        let logs = logs.lock().unwrap();
        assert!(logs.iter().any(|l| l.contains("moved Record")), "{logs:?}");
        assert!(logs.iter().any(|l| l.contains("executed successfully")));
    }
}
