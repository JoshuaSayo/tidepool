//! Android support. The Android app runs this program as a child process of its
//! foreground service (see `android/` in the repository), so the usual Android
//! APIs aren't reachable from here: TLS roots come from the system's CA folder
//! instead of the platform verifier, which needs a Java VM.

use std::path::Path;

/// Where Android keeps its trusted CA certificates (one PEM file per CA). The
/// Conscrypt APEX folder is the up-to-date one on Android 14 and later.
const CA_DIRS: [&str; 2] = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"];

/// The system's trusted certificates, or the Mozilla set built into Tidepool
/// when none can be read.
pub fn root_certificates() -> Vec<reqwest::Certificate> {
    for dir in CA_DIRS {
        let certs = read_dir_certs(Path::new(dir));
        if !certs.is_empty() {
            tracing::debug!("Loaded {} CA certificates from {dir}", certs.len());
            return certs;
        }
    }
    tracing::warn!("No system CA certificates found: using the built-in set");
    webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().filter_map(|c| reqwest::Certificate::from_der(c.as_ref()).ok()).collect()
}

fn read_dir_certs(dir: &Path) -> Vec<reqwest::Certificate> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|pem| reqwest::Certificate::from_pem(&pem).ok())
        .collect()
}
