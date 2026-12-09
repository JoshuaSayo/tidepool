//! Tidal login (OAuth device flow) and token storage, ported from tiddl.
//! Tokens are stored in tiddl's `auth.json` format so existing logins carry over.
//!
//! Max quality: Tidal stopped sending 24-bit streams to tiddl's TV client
//! (tiddl#379, tiddl#448, Tidarr#777), so its tokens top out at 16-bit
//! LOSSLESS. Only the Android app's client still gets HI_RES_LOSSLESS (python-tidal
//! `client_enable_hires`). Tidepool keeps the TV login for everything else and
//! for Dolby Atmos, and gets a second, short-lived access token for the Android
//! client from the same refresh token (the approach of tiddl#427 / Tidarr#877).
//! When Tidal won't hand that out, the user can sign in once with the Android
//! client (PKCE, like python-tidal `login_pkce`) and that login is used instead.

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
/// The Android client python-tidal uses for PKCE logins: the one Tidal still
/// sends hi-res streams to. `TIDEPOOL_HIRES_AUTH="id;secret"` overrides it.
const HIRES_CLIENT: &str = "NkJEU1JkcEs5aHFFQlRnVTt4ZXVQbVk3bmJwWjlJSWJMQWNROTNzaGthMVZOaGVVQXFONkljc3pqVEc4PQ==";
const HIRES_SCOPE: &str = "r_usr+w_usr";
const PKCE_AUTHORIZE: &str = "https://login.tidal.com/authorize";
pub const PKCE_REDIRECT: &str = "https://tidal.com/android/login/auth";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthData {
    pub token: Option<String>,
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: i64,
    pub user_id: Option<String>,
    pub country_code: Option<String>,
    /// Access token for the hi-res (Android) client. Tidepool-only fields:
    /// tiddl ignores them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hires_token: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub hires_expires_at: i64,
    /// Refresh token from a hi-res sign-in (PKCE). Without one, the hi-res
    /// token comes from `refresh_token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hires_refresh_token: Option<String>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl AuthData {
    pub fn is_logged_in(&self) -> bool {
        self.token.as_deref().is_some_and(|t| !t.is_empty())
    }
}

fn credentials(env: &str, default: &str) -> (String, String) {
    if let Ok(v) = std::env::var(env) {
        if let Some((id, secret)) = v.split_once(';') {
            return (id.to_string(), secret.to_string());
        }
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(default).expect("valid base64");
    let s = String::from_utf8(decoded).expect("utf8");
    let (id, secret) = s.split_once(';').expect("id;secret");
    (id.to_string(), secret.to_string())
}

fn client_credentials() -> (String, String) {
    credentials("TIDDL_AUTH", DEFAULT_CLIENT)
}

pub fn hires_client_credentials() -> (String, String) {
    credentials("TIDEPOOL_HIRES_AUTH", HIRES_CLIENT)
}

/// A started hi-res sign-in, waiting for the redirect URL.
struct PkceLogin {
    verifier: String,
    unique_key: String,
    started: i64,
}

/// Where the hi-res token is coming from, for the settings page.
#[derive(Debug, Clone, Serialize)]
pub struct HiresStatus {
    /// "signed_in" (hi-res sign-in), "shared" (from the main login),
    /// "unavailable" (Tidal refused; a hi-res sign-in is needed) or "unknown"
    /// (not tried yet).
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
    hires_lock: Mutex<()>,
    /// Why the last hi-res token request failed (cleared on success).
    hires_error: std::sync::Mutex<Option<(String, i64)>>,
    pkce: std::sync::Mutex<Option<PkceLogin>>,
    http: reqwest::Client,
}

impl AuthStore {
    pub fn load(path: PathBuf, http: reqwest::Client) -> Arc<Self> {
        let data = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Arc::new(Self {
            path,
            data: RwLock::new(data),
            refresh_lock: Mutex::new(()),
            hires_lock: Mutex::new(()),
            hires_error: Default::default(),
            pkce: Default::default(),
            http,
        })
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

    /// An access token for the hi-res client, refreshed when it expires within
    /// 10 minutes or when `seen` (a token Tidal just refused) is the current one.
    pub async fn hires_token(&self, seen: Option<&str>) -> Result<String> {
        let d = self.get().await;
        if let Some(t) = d.hires_token.as_deref().filter(|t| !t.is_empty()) {
            if Some(t) != seen && d.hires_expires_at - now() > 600 {
                return Ok(t.to_string());
            }
        }
        let _guard = self.hires_lock.lock().await;
        let current = self.get().await;
        if let Some(t) = current.hires_token.as_deref().filter(|t| !t.is_empty()) {
            if Some(t) != seen && current.hires_expires_at - now() > 600 {
                return Ok(t.to_string());
            }
        }
        let own = current.hires_refresh_token.is_some();
        let refresh_token = current
            .hires_refresh_token
            .clone()
            .or_else(|| current.refresh_token.clone())
            .ok_or_else(|| anyhow!("Not logged in to Tidal"))?;
        let (id, secret) = hires_client_credentials();
        let res = self
            .http
            .post(format!("{AUTH_URL}/token"))
            .form(&[
                ("client_id", id.as_str()),
                ("client_secret", secret.as_str()),
                ("refresh_token", refresh_token.as_str()),
                ("grant_type", "refresh_token"),
                ("scope", HIRES_SCOPE),
            ])
            .send()
            .await;
        let res = match res {
            Ok(r) => r,
            Err(e) => return Err(anyhow!("Could not reach Tidal for the Max quality token: {e}")),
        };
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            let msg = format!("Tidal refused the Max quality token ({status}): {}", body.chars().take(200).collect::<String>());
            // Only remember real refusals, not Tidal being down.
            if status.is_client_error() {
                *self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) = Some((msg.clone(), now()));
            }
            return Err(anyhow!(msg));
        }
        let tr: TokenResponse = res.json().await?;
        let mut updated = self.get().await;
        updated.hires_token = Some(tr.access_token.clone());
        updated.hires_expires_at = now() + tr.expires_in;
        // Tidal may rotate the refresh token; the old one then stops working.
        if let Some(rt) = tr.refresh_token {
            if own {
                updated.hires_refresh_token = Some(rt);
            } else if updated.refresh_token.as_deref() == Some(refresh_token.as_str()) {
                updated.refresh_token = Some(rt);
            }
        }
        self.set(updated).await?;
        *self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        tracing::info!("Tidal Max quality token refreshed");
        Ok(tr.access_token)
    }

    /// Forget the hi-res token after Tidal refused it for playback.
    pub async fn hires_refused(&self, reason: String) {
        let mut d = self.get().await;
        if d.hires_token.is_some() {
            d.hires_token = None;
            d.hires_expires_at = 0;
            let _ = self.set(d).await;
        }
        *self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) = Some((reason, now()));
    }

    /// False for an hour after Tidal refused the hi-res token, so a long
    /// download doesn't ask again for every song.
    pub fn hires_worth_trying(&self) -> bool {
        match &*self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) {
            Some((_, at)) => now() - at > 3600,
            None => true,
        }
    }

    pub async fn hires_status(&self) -> HiresStatus {
        let d = self.get().await;
        let error = self.hires_error.lock().unwrap_or_else(|e| e.into_inner()).clone().map(|(m, _)| m);
        let state = if error.is_some() {
            "unavailable"
        } else if d.hires_refresh_token.is_some() {
            "signed_in"
        } else if d.hires_token.is_some() {
            "shared"
        } else {
            "unknown"
        };
        HiresStatus { state, error }
    }

    /// Start a hi-res sign-in: the URL to open. After signing in, Tidal lands
    /// on a page whose URL (with `?code=`) goes to [`Self::finish_hires_login`].
    pub fn start_hires_login(&self) -> String {
        use ring::rand::SecureRandom;
        let rng = ring::rand::SystemRandom::new();
        let mut buf = [0u8; 32];
        rng.fill(&mut buf).expect("system random");
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let verifier = b64.encode(buf);
        let challenge = b64.encode(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref());
        let mut key = [0u8; 8];
        rng.fill(&mut key).expect("system random");
        let unique_key: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let (id, _) = hires_client_credentials();
        let mut url = url::Url::parse(PKCE_AUTHORIZE).expect("valid url");
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", PKCE_REDIRECT)
            .append_pair("client_id", &id)
            .append_pair("lang", "EN")
            .append_pair("appMode", "android")
            .append_pair("client_unique_key", &unique_key)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("restrict_signup", "true");
        *self.pkce.lock().unwrap_or_else(|e| e.into_inner()) = Some(PkceLogin { verifier, unique_key, started: now() });
        url.to_string()
    }

    /// Finish a hi-res sign-in with the URL Tidal redirected to.
    pub async fn finish_hires_login(&self, redirect: &str) -> Result<()> {
        let code = pkce_code(redirect)?;
        let login = self
            .pkce
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|l| now() - l.started < 30 * 60)
            .ok_or_else(|| anyhow!("The sign-in expired. Start it again."))?;
        let (id, _) = hires_client_credentials();
        let res = self
            .http
            .post(format!("{AUTH_URL}/token"))
            .form(&[
                ("code", code.as_str()),
                ("client_id", id.as_str()),
                ("grant_type", "authorization_code"),
                ("redirect_uri", PKCE_REDIRECT),
                ("scope", SCOPE),
                ("code_verifier", login.verifier.as_str()),
                ("client_unique_key", login.unique_key.as_str()),
            ])
            .send()
            .await?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(anyhow!("Tidal refused the sign-in ({status}): {}", body.chars().take(200).collect::<String>()));
        }
        let tr: TokenResponse = res.json().await?;
        let mut d = self.get().await;
        let user = tr.user_id.map(|u| u.to_string());
        if d.user_id.is_some() && user.is_some() && d.user_id != user {
            return Err(anyhow!("That is a different Tidal account than the one Tidepool is signed in with."));
        }
        if d.user_id.is_none() {
            d.user_id = user;
            d.country_code = tr.user.and_then(|u| u.country_code);
        }
        // Signed in only with the hi-res client: use it for everything.
        if !d.is_logged_in() {
            d.token = Some(tr.access_token.clone());
            d.expires_at = now() + tr.expires_in;
        }
        d.hires_token = Some(tr.access_token);
        d.hires_expires_at = now() + tr.expires_in;
        d.hires_refresh_token = tr.refresh_token;
        self.set(d).await?;
        *self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        tracing::info!("✅ Signed in to Tidal for Max quality");
        Ok(())
    }

    /// Remove the hi-res sign-in (the main login stays).
    pub async fn forget_hires_login(&self) -> Result<()> {
        let mut d = self.get().await;
        d.hires_token = None;
        d.hires_expires_at = 0;
        d.hires_refresh_token = None;
        self.set(d).await?;
        *self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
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
            let user_id = tr.user_id.map(|u| u.to_string());
            // Keep a Max quality sign-in of the same account.
            let previous = self.get().await;
            let hires_refresh_token =
                if previous.user_id.is_some() && previous.user_id == user_id { previous.hires_refresh_token } else { None };
            let data = AuthData {
                token: Some(tr.access_token),
                refresh_token: tr.refresh_token,
                expires_at: now() + tr.expires_in,
                user_id,
                country_code: tr.user.and_then(|u| u.country_code),
                hires_refresh_token,
                ..Default::default()
            };
            *self.hires_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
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

/// The `code` of the URL Tidal redirects to after a hi-res sign-in.
fn pkce_code(redirect: &str) -> Result<String> {
    let url = url::Url::parse(redirect.trim()).map_err(|_| anyhow!("That doesn't look like the address of the page Tidal opened."))?;
    url.query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .filter(|c| !c.is_empty())
        .ok_or_else(|| anyhow!("The address has no code in it. Copy the whole address of the page Tidal opened after signing in."))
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
    fn hires_credentials_are_the_android_client() {
        std::env::remove_var("TIDEPOOL_HIRES_AUTH");
        let (id, secret) = hires_client_credentials();
        assert_eq!(id, "6BDSRdpK9hqEBTgU");
        assert!(!secret.is_empty());
    }

    #[test]
    fn pkce_code_from_redirect() {
        assert_eq!(pkce_code("https://tidal.com/android/login/auth?code=abc123&state=x").unwrap(), "abc123");
        assert!(pkce_code("https://tidal.com/android/login/auth").is_err());
        assert!(pkce_code("not a url").is_err());
    }

    #[test]
    fn hires_fields_are_optional_and_not_written_when_empty() {
        let d = AuthData { token: Some("a".into()), ..Default::default() };
        let text = serde_json::to_string(&d).unwrap();
        assert!(!text.contains("hires"));
        let back: AuthData = serde_json::from_str(r#"{"token":"a","hires_refresh_token":"r"}"#).unwrap();
        assert_eq!(back.hires_refresh_token.as_deref(), Some("r"));
    }

    #[test]
    fn reads_tiddl_auth_json() {
        let json = r#"{"token":"a","refresh_token":"b","expires_at":123,"user_id":"42","country_code":"US"}"#;
        let d: AuthData = serde_json::from_str(json).unwrap();
        assert!(d.is_logged_in());
        assert_eq!(d.country_code.as_deref(), Some("US"));
    }
}
