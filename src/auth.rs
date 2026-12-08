//! Tidal login (OAuth device flow) and token storage, ported from tiddl.
//! Tokens are stored in tiddl's `auth.json` format so existing logins carry over.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

const AUTH_URL: &str = "https://auth.tidal.com/v1/oauth2";
const SCOPE: &str = "r_usr+w_usr+w_sub";
/// tiddl ships these client credentials base64-encoded; `TIDDL_AUTH="id;secret"` overrides them.
const DEFAULT_CLIENT: &str = "NE4zbjZRMXg5NUxMNUs3cDtvS09YZkpXMzcxY1g2eGFaMFB5aGdHTkJkTkxsQlpkNEFLS1lvdWdNamlrPQ==";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthData {
    pub token: Option<String>,
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: i64,
    pub user_id: Option<String>,
    pub country_code: Option<String>,
}

impl AuthData {
    pub fn is_logged_in(&self) -> bool {
        self.token.as_deref().is_some_and(|t| !t.is_empty())
    }
}

fn client_credentials() -> (String, String) {
    if let Ok(v) = std::env::var("TIDDL_AUTH") {
        if let Some((id, secret)) = v.split_once(';') {
            return (id.to_string(), secret.to_string());
        }
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(DEFAULT_CLIENT).expect("valid base64");
    let s = String::from_utf8(decoded).expect("utf8");
    let (id, secret) = s.split_once(';').expect("id;secret");
    (id.to_string(), secret.to_string())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAuth {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri_complete: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: i64,
    user_id: Option<i64>,
    user: Option<TokenUser>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenUser {
    country_code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenError {
    error: Option<String>,
    error_description: Option<String>,
}

pub enum PollResult {
    Pending,
    Expired,
    Done,
}

/// Shared, file-backed login state with a single-flight token refresh.
pub struct AuthStore {
    path: PathBuf,
    data: RwLock<AuthData>,
    refresh_lock: Mutex<()>,
    http: reqwest::Client,
}

impl AuthStore {
    pub fn load(path: PathBuf, http: reqwest::Client) -> Arc<Self> {
        let data = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Arc::new(Self { path, data: RwLock::new(data), refresh_lock: Mutex::new(()), http })
    }

    pub async fn get(&self) -> AuthData {
        self.data.read().await.clone()
    }

    pub async fn set(&self, data: AuthData) -> Result<()> {
        let text = serde_json::to_string(&data)?;
        if let Some(dir) = self.path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        tokio::fs::write(&self.path, text).await.context("saving auth.json")?;
        *self.data.write().await = data;
        Ok(())
    }

    /// Log out locally (and best-effort on Tidal's side).
    pub async fn logout(&self) -> Result<()> {
        let current = self.get().await;
        if let Some(token) = current.token {
            let _ = self.http.post("https://api.tidal.com/v1/logout").bearer_auth(token).send().await;
        }
        self.set(AuthData::default()).await
    }

    /// Refresh the access token. Concurrent callers share one refresh.
    pub async fn refresh(&self, seen_token: Option<&str>) -> Result<String> {
        let _guard = self.refresh_lock.lock().await;
        let current = self.get().await;
        // Someone else refreshed while we waited.
        if let (Some(seen), Some(now)) = (seen_token, current.token.as_deref()) {
            if seen != now {
                return Ok(now.to_string());
            }
        }
        let refresh_token = current.refresh_token.clone().ok_or_else(|| anyhow!("No refresh token, please log in to Tidal again"))?;
        let (id, secret) = client_credentials();
        let res = self
            .http
            .post(format!("{AUTH_URL}/token"))
            .basic_auth(&id, Some(&secret))
            .form(&[
                ("client_id", id.as_str()),
                ("refresh_token", refresh_token.as_str()),
                ("grant_type", "refresh_token"),
                ("scope", SCOPE),
            ])
            .send()
            .await?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(anyhow!("Token refresh failed ({status}): {body}"));
        }
        let tr: TokenResponse = res.json().await?;
        let mut updated = current;
        updated.token = Some(tr.access_token.clone());
        updated.expires_at = now() + tr.expires_in;
        if let Some(rt) = tr.refresh_token {
            updated.refresh_token = Some(rt);
        }
        self.set(updated).await?;
        tracing::info!("Tidal token refreshed");
        Ok(tr.access_token)
    }

    /// Refresh when the token expires within `early_secs` (tiddl uses 600).
    pub async fn ensure_fresh(&self, early_secs: i64) -> Result<()> {
        let d = self.get().await;
        if !d.is_logged_in() {
            return Err(anyhow!("Not logged in to Tidal"));
        }
        if d.expires_at != 0 && d.expires_at - now() < early_secs {
            self.refresh(d.token.as_deref()).await?;
        }
        Ok(())
    }

    pub async fn start_device_login(&self) -> Result<DeviceAuth> {
        let (id, _) = client_credentials();
        let res = self
            .http
            .post(format!("{AUTH_URL}/device_authorization"))
            .form(&[("client_id", id.as_str()), ("scope", SCOPE)])
            .send()
            .await?
            .error_for_status()?;
        Ok(res.json().await?)
    }

    pub async fn poll_device_login(&self, device_code: &str) -> Result<PollResult> {
        let (id, secret) = client_credentials();
        let res = self
            .http
            .post(format!("{AUTH_URL}/token"))
            .basic_auth(&id, Some(&secret))
            .form(&[
                ("client_id", id.as_str()),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("scope", SCOPE),
            ])
            .send()
            .await?;
        if res.status().is_success() {
            let tr: TokenResponse = res.json().await?;
            let data = AuthData {
                token: Some(tr.access_token),
                refresh_token: tr.refresh_token,
                expires_at: now() + tr.expires_in,
                user_id: tr.user_id.map(|u| u.to_string()),
                country_code: tr.user.and_then(|u| u.country_code),
            };
            self.set(data).await?;
            return Ok(PollResult::Done);
        }
        let err: TokenError = res.json().await.unwrap_or(TokenError { error: None, error_description: None });
        match err.error.as_deref() {
            Some("authorization_pending") => Ok(PollResult::Pending),
            Some("expired_token") => Ok(PollResult::Expired),
            other => Err(anyhow!("AuthError: {} {}", other.unwrap_or("unknown"), err.error_description.unwrap_or_default())),
        }
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_decode() {
        std::env::remove_var("TIDDL_AUTH");
        let (id, secret) = client_credentials();
        assert!(!id.is_empty() && !secret.is_empty());
    }

    #[test]
    fn reads_tiddl_auth_json() {
        let json = r#"{"token":"a","refresh_token":"b","expires_at":123,"user_id":"42","country_code":"US"}"#;
        let d: AuthData = serde_json::from_str(json).unwrap();
        assert!(d.is_logged_in());
        assert_eq!(d.country_code.as_deref(), Some("US"));
    }
}
