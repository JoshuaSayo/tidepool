//! What Tailscale knows: this computer's address and which of your devices are online.
//!
//! Read with `tailscale status --json`; Tidepool works without Tailscale, the
//! phone page then just can't show who is online.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    /// Machine name as shown in Tailscale (`redmi-15c`).
    pub name: String,
    /// MagicDNS name without the trailing dot (`redmi-15c.tail1234.ts.net`).
    pub dns_name: String,
    pub os: String,
    pub ips: Vec<String>,
    pub online: bool,
    pub last_seen: Option<String>,
}

impl Peer {
    pub fn is_phone(&self) -> bool {
        matches!(self.os.to_ascii_lowercase().as_str(), "android" | "ios")
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Tailscale is installed and connected.
    pub running: bool,
    #[serde(rename = "self")]
    pub me: Option<Peer>,
    pub peers: Vec<Peer>,
    /// Why there is no status (not installed, logged out...).
    pub error: Option<String>,
}

impl Status {
    /// The device that has this Tailscale address.
    pub fn peer_by_ip(&self, ip: &IpAddr) -> Option<&Peer> {
        let ip = ip.to_string();
        self.peers.iter().find(|p| p.ips.contains(&ip))
    }
}

fn peer(v: &Value) -> Peer {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let dns_name = s("DNSName").trim_end_matches('.').to_string();
    // Phones often report "localhost" as their host name: the MagicDNS label is
    // the name people see in Tailscale's apps.
    let label = dns_name.split('.').next().unwrap_or_default().to_string();
    let host = s("HostName");
    let name = if !label.is_empty() { label } else { host };
    let last_seen = Some(s("LastSeen")).filter(|t| !t.is_empty() && !t.starts_with("0001-"));
    Peer {
        name,
        dns_name,
        os: s("OS"),
        ips: v
            .get("TailscaleIPs")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
        online: v.get("Online").and_then(Value::as_bool).unwrap_or(false),
        last_seen,
    }
}

/// Parse `tailscale status --json`.
pub fn parse(json: &str) -> Status {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Status { error: Some("Tailscale gave an answer Tidepool doesn't understand".into()), ..Default::default() };
    };
    let state = v.get("BackendState").and_then(Value::as_str).unwrap_or_default();
    let me = v.get("Self").map(peer);
    let mut peers: Vec<Peer> = v.get("Peer").and_then(Value::as_object).map(|m| m.values().map(peer).collect()).unwrap_or_default();
    peers.sort_by(|a, b| b.online.cmp(&a.online).then(a.name.cmp(&b.name)));
    let running = state == "Running";
    let error = (!running).then(|| match state {
        "NeedsLogin" => "Tailscale is installed but not signed in".to_string(),
        "Stopped" => "Tailscale is turned off on this computer".to_string(),
        "" => "Tailscale didn't say whether it is connected".to_string(),
        s => format!("Tailscale is not connected ({s})"),
    });
    Status { running, me, peers, error }
}

fn candidates() -> Vec<String> {
    let mut v = vec![];
    let custom = crate::settings::env("TAILSCALE_PATH");
    if !custom.is_empty() {
        v.push(custom);
    }
    if cfg!(windows) {
        v.push(r"C:\Program Files\Tailscale\tailscale.exe".into());
    }
    if cfg!(target_os = "macos") {
        v.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale".into());
    }
    v.push("tailscale".into());
    v
}

async fn run() -> Status {
    let mut last_err = String::new();
    for bin in candidates() {
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.args(["status", "--json"]).kill_on_drop(true).stdin(std::process::Stdio::null());
        #[cfg(windows)]
        {
            // No console window flashing up every few seconds.
            cmd.creation_flags(0x0800_0000);
        }
        match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
            Ok(Ok(out)) if !out.stdout.is_empty() => return parse(&String::from_utf8_lossy(&out.stdout)),
            Ok(Ok(out)) => last_err = String::from_utf8_lossy(&out.stderr).trim().to_string(),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(Err(e)) => last_err = e.to_string(),
            Err(_) => last_err = "Tailscale took too long to answer".into(),
        }
    }
    let error = if last_err.is_empty() { "Tailscale is not installed on this computer".to_string() } else { last_err };
    Status { error: Some(error), ..Default::default() }
}

/// `tailscale status`, asked at most every 15 seconds.
#[derive(Default)]
pub struct Cache {
    last: Mutex<Option<(Instant, Status)>>,
}

impl Cache {
    pub async fn get(&self) -> Status {
        let mut last = self.last.lock().await;
        if let Some((at, s)) = last.as_ref() {
            if at.elapsed() < Duration::from_secs(15) {
                return s.clone();
            }
        }
        let s = run().await;
        *last = Some((Instant::now(), s.clone()));
        s
    }
}

/// Addresses Tailscale hands out: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
pub fn is_tailscale_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "BackendState": "Running",
      "Self": {"HostName": "deuswa", "DNSName": "deuswa.tail1234.ts.net.", "OS": "windows",
               "TailscaleIPs": ["100.91.72.99", "fd7a:115c:a1e0::1"], "Online": true},
      "Peer": {
        "nodekey:a": {"HostName": "localhost", "DNSName": "redmi-15c.tail1234.ts.net.", "OS": "android",
                      "TailscaleIPs": ["100.101.2.3"], "Online": true, "LastSeen": "0001-01-01T00:00:00Z"},
        "nodekey:b": {"HostName": "old-pc", "DNSName": "old-pc.tail1234.ts.net.", "OS": "linux",
                      "TailscaleIPs": ["100.70.0.9"], "Online": false, "LastSeen": "2026-11-29T10:00:00Z"}
      }
    }"#;

    #[test]
    fn reads_devices() {
        let s = parse(SAMPLE);
        assert!(s.running);
        assert_eq!(s.me.as_ref().unwrap().ips[0], "100.91.72.99");
        assert_eq!(s.peers.len(), 2);
        let phone = &s.peers[0];
        assert_eq!(phone.name, "redmi-15c");
        assert!(phone.is_phone() && phone.online && phone.last_seen.is_none());
        assert_eq!(s.peer_by_ip(&"100.101.2.3".parse().unwrap()).unwrap().name, "redmi-15c");
        assert_eq!(s.peers[1].last_seen.as_deref(), Some("2026-11-29T10:00:00Z"));
    }

    #[test]
    fn explains_why_it_is_not_connected() {
        let s = parse(r#"{"BackendState": "NeedsLogin"}"#);
        assert!(!s.running);
        assert!(s.error.unwrap().contains("not signed in"));
    }

    #[test]
    fn tailscale_addresses() {
        assert!(is_tailscale_ip(&"100.91.72.99".parse().unwrap()));
        assert!(!is_tailscale_ip(&"100.20.0.1".parse().unwrap()));
        assert!(!is_tailscale_ip(&"192.168.1.5".parse().unwrap()));
        assert!(is_tailscale_ip(&"fd7a:115c:a1e0::5".parse().unwrap()));
    }
}
