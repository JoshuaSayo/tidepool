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

/// Name lookups for Tidepool's HTTP client on Android: the system resolver
/// first (it honours Private DNS), then plain DNS to the network's servers
/// (passed by the app in `TIDEPOOL_DNS`) and public ones. Some phones answer
/// "No address associated with hostname" to programs an app starts, even
/// though their sockets work.
pub struct Resolver {
    servers: Vec<std::net::SocketAddr>,
}

impl Resolver {
    pub fn new() -> Self {
        Self { servers: crate::direct_dns::servers(&crate::settings::env("TIDEPOOL_DNS")) }
    }
}

impl reqwest::dns::Resolve for Resolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let servers = self.servers.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let h = host.clone();
            let system = tokio::task::spawn_blocking(move || {
                use std::net::ToSocketAddrs;
                (h.as_str(), 0).to_socket_addrs().map(|a| a.collect::<Vec<_>>())
            })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;
            let system_err = match system {
                Ok(addrs) if !addrs.is_empty() => return Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs),
                Ok(_) => "no addresses".to_string(),
                Err(e) => e.to_string(),
            };
            match crate::direct_dns::lookup(&host, &servers).await {
                Ok(ips) => {
                    tracing::debug!("Looked up {host} with plain DNS (Android's resolver said: {system_err})");
                    let addrs: Vec<std::net::SocketAddr> = ips.into_iter().map(|ip| std::net::SocketAddr::new(ip, 0)).collect();
                    Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
                }
                Err(e) => {
                    let blocked = e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(1);
                    let msg = if blocked {
                        format!("Android is blocking Tidepool's internet access ({e}). Allow it in the phone's settings for Tidepool: mobile data and Wi-Fi, and battery saver set to No restrictions")
                    } else {
                        format!("could not look up {host} (Android: {system_err}; DNS: {e})")
                    };
                    Err(Box::new(std::io::Error::other(msg)) as Box<dyn std::error::Error + Send + Sync>)
                }
            }
        })
    }
}
