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
/// though their sockets work. Once the system resolver has failed it is
/// skipped for a while, and answers are cached, so new connections don't pay
/// for a failed lookup each time.
#[derive(Clone)]
pub struct Resolver(std::sync::Arc<ResolverInner>);

struct ResolverInner {
    servers: Vec<std::net::SocketAddr>,
    state: std::sync::Mutex<ResolverState>,
}

#[derive(Default)]
struct ResolverState {
    cache: std::collections::HashMap<String, (std::time::Instant, Vec<std::net::IpAddr>)>,
    system_broken_until: Option<std::time::Instant>,
}

const CACHE_FOR: std::time::Duration = std::time::Duration::from_secs(300);
const SKIP_SYSTEM_FOR: std::time::Duration = std::time::Duration::from_secs(600);

impl Resolver {
    pub fn new() -> Self {
        Self(std::sync::Arc::new(ResolverInner {
            servers: crate::direct_dns::servers(&crate::settings::env("TIDEPOOL_DNS")),
            state: Default::default(),
        }))
    }
}

fn addrs(ips: Vec<std::net::IpAddr>) -> reqwest::dns::Addrs {
    Box::new(ips.into_iter().map(|ip| std::net::SocketAddr::new(ip, 0)).collect::<Vec<_>>().into_iter())
}

impl reqwest::dns::Resolve for Resolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let me = self.0.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            let now = std::time::Instant::now();
            let skip_system = {
                let st = me.state.lock().unwrap();
                if let Some((at, ips)) = st.cache.get(&host) {
                    if now.duration_since(*at) < CACHE_FOR {
                        return Ok(addrs(ips.clone()));
                    }
                }
                st.system_broken_until.is_some_and(|t| now < t)
            };

            let mut system_err = "skipped after earlier failures".to_string();
            if !skip_system {
                let h = host.clone();
                let system = tokio::task::spawn_blocking(move || {
                    use std::net::ToSocketAddrs;
                    (h.as_str(), 0).to_socket_addrs().map(|a| a.map(|sa| sa.ip()).collect::<Vec<_>>())
                })
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))?;
                match system {
                    // The system resolver caches on its own: no need to keep these.
                    Ok(ips) if !ips.is_empty() => return Ok(addrs(ips)),
                    Ok(_) => system_err = "no addresses".into(),
                    Err(e) => system_err = e.to_string(),
                }
            }

            match crate::direct_dns::lookup(&host, &me.servers).await {
                Ok(ips) => {
                    tracing::debug!("Looked up {host} with plain DNS (Android's resolver: {system_err})");
                    let mut st = me.state.lock().unwrap();
                    // Android's resolver failed where plain DNS works: skip it
                    // for a while. (When both fail, e.g. with no network yet,
                    // the next lookup tries Android's resolver again.)
                    if !skip_system {
                        st.system_broken_until = Some(now + SKIP_SYSTEM_FOR);
                    }
                    st.cache.insert(host, (now, ips.clone()));
                    Ok(addrs(ips))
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
