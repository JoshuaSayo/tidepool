//! Settings from environment variables, using Tidarr's names so its docs
//! apply. They can also live in a `.env` file in the data folder, which is
//! easier than system environment variables on a work laptop.

use std::path::Path;

/// Load `KEY=VALUE` lines from `path` into the environment. Variables that are
/// already set win. Must run before any threads are started.
pub fn load_dotenv(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for (k, v) in parse_dotenv(&text) {
        if std::env::var_os(&k).is_none() {
            std::env::set_var(k, v);
        }
    }
}

pub fn parse_dotenv(text: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let v = v.trim();
        let v = if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
            v[1..v.len() - 1].to_string()
        } else {
            // strip trailing comments on unquoted values
            v.split(" #").next().unwrap_or("").trim().to_string()
        };
        out.push((k.to_string(), v));
    }
    out
}

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

pub fn flag(name: &str) -> bool {
    env(name).eq_ignore_ascii_case("true")
}

/// The `parameters` block of `/api/settings`, as Tidarr sends it. Integrations
/// that Tidepool does not implement yet are still listed (empty) so the UI
/// hides them.
pub fn parameters() -> serde_json::Value {
    let mut m = serde_json::Map::new();
    let keys = [
        "ENABLE_BEETS",
        "REPLAY_GAIN",
        "PLEX_URL",
        "PLEX_PUBLIC_URL",
        "PLEX_LIBRARY",
        "PLEX_TOKEN",
        "PLEX_PATH",
        "JELLYFIN_URL",
        "JELLYFIN_PUBLIC_URL",
        "JELLYFIN_API_KEY",
        "NAVIDROME_URL",
        "NAVIDROME_PUBLIC_URL",
        "NAVIDROME_USER",
        "GOTIFY_URL",
        "GOTIFY_TOKEN",
        "NTFY_URL",
        "NTFY_TOPIC",
        "NTFY_TOKEN",
        "NTFY_PRIORITY",
        "PUID",
        "PGID",
        "UMASK",
        "APPRISE_API_ENDPOINT",
        "APPRISE_API_TAG",
        "PUSH_OVER_URL",
        "LOCK_QUALITY",
        "NO_DOWNLOAD",
        "ENABLE_HISTORY",
        "M3U_BASEPATH_FILE",
        "PLAYLIST_ALBUMS",
        "ARTIST_SINGLE_DOWNLOAD",
        "DOWNLOAD_BATCH_SIZE",
        "DOWNLOAD_BATCH_DELAY",
    ];
    // Not implemented yet: keep the UI from showing controls that would do nothing.
    let unsupported = [
        "ENABLE_BEETS",
        "REPLAY_GAIN",
        "PLEX_URL",
        "PLEX_PUBLIC_URL",
        "JELLYFIN_URL",
        "JELLYFIN_PUBLIC_URL",
        "NAVIDROME_URL",
        "NAVIDROME_PUBLIC_URL",
        "NO_DOWNLOAD",
        "PLAYLIST_ALBUMS",
        "DOWNLOAD_BATCH_SIZE",
        "DOWNLOAD_BATCH_DELAY",
    ];
    for k in keys {
        let v = if unsupported.contains(&k) { String::new() } else { env(k) };
        m.insert(k.into(), v.into());
    }
    m.insert("NAVIDROME_PASSWORD".into(), "".into());
    m.insert("SYNC_CRON_EXPRESSION".into(), crate::sync::cron_expression().into());
    m.insert("TIDARR_VERSION".into(), env!("CARGO_PKG_VERSION").into());
    serde_json::Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv() {
        let t = "# comment\nADMIN_PASSWORD=\"s3cret #1\"\nexport ENABLE_HISTORY=true # on\nBAD LINE\nM3U_BASEPATH_FILE='/music'\n";
        let v = parse_dotenv(t);
        assert_eq!(
            v,
            vec![
                ("ADMIN_PASSWORD".to_string(), "s3cret #1".to_string()),
                ("ENABLE_HISTORY".to_string(), "true".to_string()),
                ("M3U_BASEPATH_FILE".to_string(), "/music".to_string()),
            ]
        );
    }
}
