//! Optional password protection (`ADMIN_PASSWORD`), session tokens, the API
//! key used by *arr apps, and signed preview URLs.
//!
//! Tokens are standard HS256 JWTs. Unlike Tidarr they do not carry the
//! password itself, only a short hash of it, so changing the password logs
//! everyone out.

use std::path::{Path, PathBuf};

use anyhow::Result;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::RwLock;

const TOKEN_TTL_SECS: i64 = 12 * 3600;

pub struct Security {
    admin_password: Option<String>,
    key: hmac::Key,
    api_key: RwLock<String>,
    api_key_file: PathBuf,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    SystemRandom::new().fill(&mut buf).expect("system random");
    hex(&buf)
}

/// Constant-time comparison.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn read_or_create(path: &Path, len: usize) -> String {
    if let Ok(s) = std::fs::read_to_string(path) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    let s = random_hex(len);
    if let Err(e) = write_private(path, &s) {
        tracing::warn!("could not save {}: {e}", path.display());
    }
    s
}

pub fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    std::fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

impl Security {
    pub fn new(root: &Path, api_key_file: PathBuf) -> Self {
        let admin_password = Some(crate::settings::env("ADMIN_PASSWORD")).filter(|p| !p.is_empty());
        let secret = Some(crate::settings::env("JWT_SECRET"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| read_or_create(&root.join(".jwt-secret"), 32));
        let api_key = read_or_create(&api_key_file, 32);
        tracing::info!("🔑 API key ready ({}...)", &api_key[..8.min(api_key.len())]);
        Self { admin_password, key: hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()), api_key: RwLock::new(api_key), api_key_file }
    }

    pub fn auth_active(&self) -> bool {
        self.admin_password.is_some()
    }

    fn password_hash(&self) -> String {
        let pw = self.admin_password.as_deref().unwrap_or("");
        hex(ring::digest::digest(&ring::digest::SHA256, pw.as_bytes()).as_ref())[..16].to_string()
    }

    pub fn password_ok(&self, password: &str) -> bool {
        match &self.admin_password {
            None => true,
            Some(p) => same(p, password),
        }
    }

    pub fn issue_token(&self) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let now = crate::auth::now();
        let payload = serde_json::json!({ "sub": "tidepool", "pwh": self.password_hash(), "iat": now, "exp": now + TOKEN_TTL_SECS });
        let payload = URL_SAFE_NO_PAD.encode(payload.to_string());
        let signing_input = format!("{header}.{payload}");
        let sig = URL_SAFE_NO_PAD.encode(hmac::sign(&self.key, signing_input.as_bytes()).as_ref());
        format!("{signing_input}.{sig}")
    }

    pub fn verify_token(&self, token: &str) -> Result<(), &'static str> {
        let mut parts = token.split('.');
        let (Some(h), Some(p), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return Err("JWT decode failed");
        };
        let sig = URL_SAFE_NO_PAD.decode(s).map_err(|_| "JWT decode failed")?;
        hmac::verify(&self.key, format!("{h}.{p}").as_bytes(), &sig).map_err(|_| "JWT decode failed")?;
        let payload: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p).map_err(|_| "JWT decode failed")?).map_err(|_| "JWT decode failed")?;
        if payload["exp"].as_i64().unwrap_or(0) < crate::auth::now() {
            return Err("JWT expired");
        }
        if payload["pwh"].as_str() != Some(self.password_hash().as_str()) {
            return Err("Wrong password");
        }
        Ok(())
    }

    pub async fn api_key(&self) -> String {
        self.api_key.read().await.clone()
    }

    pub async fn regenerate_api_key(&self) -> Result<String> {
        let k = random_hex(32);
        write_private(&self.api_key_file, &k)?;
        *self.api_key.write().await = k.clone();
        Ok(k)
    }

    /// Tidarr's `ensureAccessIsGranted`.
    pub async fn check(&self, bearer: Option<&str>, api_key: Option<&str>) -> Result<(), &'static str> {
        if !self.auth_active() {
            return Ok(());
        }
        if let Some(k) = api_key.filter(|k| !k.is_empty()) {
            return if same(k, &self.api_key().await) { Ok(()) } else { Err("Invalid API key") };
        }
        let Some(token) = bearer.filter(|t| !t.is_empty()) else { return Err("Token required") };
        self.verify_token(token)
    }

    /// Signature for `/api/stream/play/:id` (the audio element cannot send headers).
    pub fn sign_stream(&self, id: &str, expires: i64) -> String {
        hex(hmac::sign(&self.key, format!("{id}:{expires}").as_bytes()).as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sec(pw: Option<&str>) -> Security {
        let dir = tempfile::tempdir().unwrap();
        Security {
            admin_password: pw.map(str::to_string),
            key: hmac::Key::new(hmac::HMAC_SHA256, b"k"),
            api_key: RwLock::new("abc".into()),
            api_key_file: dir.path().join("k"),
        }
    }

    #[tokio::test]
    async fn token_roundtrip() {
        let s = sec(Some("pw"));
        let t = s.issue_token();
        assert!(s.verify_token(&t).is_ok());
        assert!(s.check(Some(&t), None).await.is_ok());
        assert_eq!(s.check(None, None).await, Err("Token required"));
        assert!(s.check(None, Some("abc")).await.is_ok());
        assert_eq!(s.check(Some(&t), Some("nope")).await, Err("Invalid API key"));
        let mut bad = t.clone();
        bad.push('x');
        assert!(s.verify_token(&bad).is_err());
        // Changing the password invalidates tokens
        let other = Security { admin_password: Some("new".into()), ..sec(None) };
        assert_eq!(other.verify_token(&t), Err("Wrong password"));
    }

    #[tokio::test]
    async fn open_when_no_password() {
        let s = sec(None);
        assert!(s.check(None, None).await.is_ok());
        assert!(s.password_ok("anything"));
    }
}
