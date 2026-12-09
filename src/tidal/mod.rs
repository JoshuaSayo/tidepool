//! Tidal API client: the endpoints tiddl uses, with token refresh on 401.

pub mod models;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::time::Instant;

use crate::auth::AuthStore;
use models::*;

pub const API_URL: &str = "https://api.tidal.com/v1";
const PAGE_LIMIT: u32 = 100;
const MAX_RETRIES: u32 = 5;
/// How many times one request waits out a rate limit before giving up.
const RATE_LIMIT_TRIES: u32 = 8;
/// Pauses after HTTP 429 when Tidal doesn't say how long to wait: each new
/// rate limit within [`STRIKE_MEMORY`] waits longer.
const RATE_LIMIT_WAITS: [u64; 5] = [10, 30, 60, 120, 180];
const STRIKE_MEMORY: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Tidal is rate limiting requests (HTTP 429)")]
    RateLimited,
    #[error("Tidal API error {status}: {message}")]
    Status { status: u16, message: String },
    #[error("Network error: {0}")]
    Network(String),
}

impl ApiError {
    pub fn is_network(&self) -> bool {
        matches!(self, ApiError::Network(_)) || matches!(self, ApiError::Status { status, .. } if *status >= 500)
    }
}

/// Shared by every copy of the client: after an HTTP 429 all requests wait
/// together instead of each one failing.
#[derive(Default)]
struct Throttle {
    until: Option<Instant>,
    strikes: u32,
    last_hit: Option<Instant>,
}

impl Throttle {
    /// Start a pause after a 429, unless one is already running (the request
    /// was sent before it began). Returns the new pause.
    fn hit(&mut self, now: Instant, retry_after: Option<Duration>) -> Option<Duration> {
        if self.until.is_some_and(|u| u > now) {
            return None;
        }
        if self.last_hit.is_none_or(|h| now.duration_since(h) > STRIKE_MEMORY) {
            self.strikes = 0;
        }
        let step = RATE_LIMIT_WAITS[(self.strikes as usize).min(RATE_LIMIT_WAITS.len() - 1)];
        let wait = retry_after.unwrap_or(Duration::from_secs(step));
        self.strikes += 1;
        self.last_hit = Some(now);
        self.until = Some(now + wait);
        Some(wait)
    }
}

/// `Retry-After` in seconds, if Tidal sends it.
fn retry_after(res: &reqwest::Response) -> Option<Duration> {
    let secs: u64 = res.headers().get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim().parse().ok()?;
    Some(Duration::from_secs(secs.clamp(1, 600)))
}

fn human_secs(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => format!("{s} s"),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{} min {} s", s / 60, s % 60),
    }
}

/// Where the client says it is waiting for Tidal (a download's console).
pub type Notice = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
pub struct TidalApi {
    pub http: reqwest::Client,
    pub auth: Arc<AuthStore>,
    base: String,
    throttle: Arc<std::sync::Mutex<Throttle>>,
    notice: Option<Notice>,
}

impl TidalApi {
    pub fn new(http: reqwest::Client, auth: Arc<AuthStore>) -> Self {
        Self { http, auth, base: API_URL.into(), throttle: Default::default(), notice: None }
    }

    /// The same client (same rate-limit pauses) reporting waits to `notice`.
    pub fn with_notice(&self, notice: Notice) -> Self {
        Self { notice: Some(notice), ..self.clone() }
    }

    /// Wait while a rate-limit pause is running.
    async fn wait_turn(&self) {
        loop {
            let until = self.throttle.lock().unwrap_or_else(|e| e.into_inner()).until;
            match until {
                Some(u) if u > Instant::now() => tokio::time::sleep_until(u).await,
                _ => return,
            }
        }
    }

    fn rate_limited(&self, endpoint: &str, retry_after: Option<Duration>) {
        let wait = self.throttle.lock().unwrap_or_else(|e| e.into_inner()).hit(Instant::now(), retry_after);
        if let Some(w) = wait {
            tracing::warn!("Tidal rate limit on {endpoint}: pausing requests for {}s", w.as_secs());
            if let Some(n) = &self.notice {
                n(format!("⏳ Tidal asked Tidepool to slow down. Waiting {} before continuing...", human_secs(w)));
            }
        }
    }

    async fn country(&self) -> String {
        self.auth.get().await.country_code.unwrap_or_else(|| "US".into())
    }

    async fn user_id(&self) -> Result<String> {
        self.auth.get().await.user_id.ok_or_else(|| anyhow!("Not logged in to Tidal"))
    }

    /// GET `{API_URL}/{endpoint}` and decode JSON, refreshing the token once on 401.
    pub async fn get<T: DeserializeOwned>(&self, endpoint: &str, params: &[(&str, String)]) -> Result<T> {
        let value = self.get_value(endpoint, params).await?;
        Ok(serde_json::from_value(value)?)
    }

    pub async fn get_value(&self, endpoint: &str, params: &[(&str, String)]) -> Result<Value> {
        self.get_value_as(endpoint, params, false).await
    }

    /// Like [`Self::get_value`], with the hi-res client's token when `hires`.
    async fn get_value_as(&self, endpoint: &str, params: &[(&str, String)], hires: bool) -> Result<Value> {
        let mut refreshed = false;
        let mut attempt = 0;
        let mut rate_tries = 0;
        loop {
            self.wait_turn().await;
            attempt += 1;
            let token = if hires { self.auth.hires_token(None).await? } else { self.auth.get().await.token.unwrap_or_default() };
            // One API call never hangs: a stalled connection (or name lookup)
            // fails after a minute and is retried below.
            let mut req = self
                .http
                .get(format!("{}/{endpoint}", self.base))
                .bearer_auth(&token)
                .header("Accept", "application/json")
                .timeout(Duration::from_secs(60));
            if hires {
                req = req.header("X-Tidal-Token", crate::auth::hires_client_credentials().0);
            }
            let res = req.query(params).send().await;
            let res = match res {
                Ok(r) => r,
                Err(e) => {
                    if attempt < MAX_RETRIES {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    return Err(ApiError::Network(e.to_string()).into());
                }
            };
            let status = res.status().as_u16();
            if status == 401 && !refreshed {
                refreshed = true;
                if hires {
                    self.auth.hires_token(Some(&token)).await?;
                } else {
                    self.auth.refresh(Some(&token)).await?;
                }
                continue;
            }
            if status == 429 {
                rate_tries += 1;
                if rate_tries >= RATE_LIMIT_TRIES {
                    return Err(ApiError::RateLimited.into());
                }
                attempt -= 1;
                self.rate_limited(endpoint, retry_after(&res));
                continue;
            }
            let body = match res.text().await {
                Ok(b) => b,
                Err(e) if attempt < MAX_RETRIES => {
                    tracing::warn!("reading {endpoint}: {e}, retrying");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                Err(e) => return Err(ApiError::Network(e.to_string()).into()),
            };
            if !(200..300).contains(&status) {
                let message = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("userMessage").and_then(|m| m.as_str()).map(str::to_string))
                    .unwrap_or_else(|| body.chars().take(200).collect());
                if status >= 500 && attempt < MAX_RETRIES {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                return Err(ApiError::Status { status, message }.into());
            }
            return match serde_json::from_str(&body) {
                Ok(v) => Ok(v),
                Err(_) if attempt < MAX_RETRIES => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                Err(e) => Err(anyhow!("Invalid JSON from Tidal ({endpoint}): {e}")),
            };
        }
    }

    async fn paged<T: DeserializeOwned>(&self, endpoint: &str, extra: &[(&str, String)]) -> Result<Vec<T>> {
        let country = self.country().await;
        let mut out = Vec::new();
        let mut offset = 0u32;
        loop {
            let mut params: Vec<(&str, String)> =
                vec![("countryCode", country.clone()), ("limit", PAGE_LIMIT.to_string()), ("offset", offset.to_string())];
            params.extend(extra.iter().cloned());
            let page: Page<T> = self.get(endpoint, &params).await?;
            let n = page.items.len() as u32;
            out.extend(page.items);
            offset += if page.limit > 0 { page.limit.min(PAGE_LIMIT) } else { PAGE_LIMIT };
            if n == 0 || offset >= page.total_number_of_items {
                break;
            }
        }
        Ok(out)
    }

    async fn cc(&self) -> Vec<(&'static str, String)> {
        vec![("countryCode", self.country().await)]
    }

    pub async fn track(&self, id: &str) -> Result<Track> {
        self.get(&format!("tracks/{id}"), &self.cc().await).await
    }
    pub async fn album(&self, id: &str) -> Result<Album> {
        self.get(&format!("albums/{id}"), &self.cc().await).await
    }
    pub async fn video(&self, id: &str) -> Result<Video> {
        self.get(&format!("videos/{id}"), &self.cc().await).await
    }
    pub async fn playlist(&self, uuid: &str) -> Result<Playlist> {
        self.get(&format!("playlists/{uuid}"), &self.cc().await).await
    }
    pub async fn album_items_credits(&self, id: &str) -> Result<Vec<RawItem>> {
        self.paged(&format!("albums/{id}/items/credits"), &[]).await
    }
    pub async fn album_review(&self, id: &str) -> Result<AlbumReview> {
        self.get(&format!("albums/{id}/review"), &self.cc().await).await
    }
    pub async fn album_items(&self, id: &str) -> Result<Vec<RawItem>> {
        self.paged(&format!("albums/{id}/items"), &[]).await
    }
    pub async fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<Track>> {
        let mut params = self.cc().await;
        params.extend([("query", query.to_string()), ("limit", limit.to_string()), ("types", "TRACKS".to_string())]);
        let res: SearchResult = self.get("search", &params).await?;
        let mut tracks = res.tracks.items;
        for t in &mut tracks {
            if t.artist.is_none() {
                t.artist = models::main_artist(&None, &t.artists).cloned();
            }
        }
        Ok(tracks)
    }
    pub async fn playlist_items(&self, uuid: &str) -> Result<Vec<RawItem>> {
        self.paged(&format!("playlists/{uuid}/items"), &[]).await
    }
    pub async fn mix_items(&self, id: &str) -> Result<Vec<RawItem>> {
        self.paged(&format!("mixes/{id}/items"), &[]).await
    }
    pub async fn artist_albums(&self, id: &str, singles: bool) -> Result<Vec<Album>> {
        let filter = if singles { "EPSANDSINGLES" } else { "ALBUMS" };
        self.paged(&format!("artists/{id}/albums"), &[("filter", filter.to_string())]).await
    }
    pub async fn artist_videos(&self, id: &str) -> Result<Vec<Video>> {
        self.paged(&format!("artists/{id}/videos"), &[]).await
    }
    pub async fn favorite_ids(&self) -> Result<FavoriteIds> {
        let uid = self.user_id().await?;
        self.get(&format!("users/{uid}/favorites/ids"), &self.cc().await).await
    }
    pub async fn favorite_albums(&self) -> Result<Vec<Album>> {
        let uid = self.user_id().await?;
        let entries: Vec<FavoriteEntry<Album>> =
            self.paged(&format!("users/{uid}/favorites/albums"), &[("order", "DATE".into()), ("orderDirection", "DESC".into())]).await?;
        Ok(entries.into_iter().map(|e| e.item).collect())
    }
    pub async fn favorite_tracks(&self) -> Result<Vec<Track>> {
        let uid = self.user_id().await?;
        let entries: Vec<FavoriteEntry<Track>> =
            self.paged(&format!("users/{uid}/favorites/tracks"), &[("order", "DATE".into()), ("orderDirection", "DESC".into())]).await?;
        Ok(entries.into_iter().map(|e| e.item).collect())
    }
    pub async fn lyrics(&self, track_id: u64) -> Result<Lyrics> {
        self.get(&format!("tracks/{track_id}/lyrics"), &self.cc().await).await
    }
    /// With `stereo_only`, ask for the stereo version of tracks that also have a
    /// Dolby Atmos mix. Otherwise Tidal sends the Atmos stream for those tracks.
    ///
    /// With `hires`, ask with the hi-res client's token (see `auth`): the
    /// main login only gets 16-bit. If Tidal won't give that token or refuses
    /// it, this falls back to the main login and says why in `notice`.
    pub async fn track_stream(&self, track_id: u64, quality: &str, stereo_only: bool, hires: bool) -> Result<TrackStream> {
        let mut params =
            vec![("audioquality", quality.to_string()), ("playbackmode", "STREAM".into()), ("assetpresentation", "FULL".into())];
        if stereo_only {
            params.push(("immersiveaudio", "false".into()));
        }
        let endpoint = format!("tracks/{track_id}/playbackinfopostpaywall");
        if !hires {
            return self.get(&endpoint, &params).await;
        }
        let err = match self.get_value_as(&endpoint, &params, true).await {
            Ok(v) => return Ok(serde_json::from_value(v)?),
            Err(e) if is_auth_problem(&e) => e,
            Err(e) => return Err(e),
        };
        // A 401/403 can also be the track itself (region, not ready): only
        // blame the hi-res token when the main login gets the stream.
        let stream: TrackStream = self.get(&endpoint, &params).await?;
        let reason = format!("{err:#}");
        tracing::warn!("Max quality token not usable, downloading in 16-bit: {reason}");
        let first = self.auth.hires_status().await.error.is_none();
        self.auth.hires_refused(reason).await;
        if first {
            if let Some(n) = &self.notice {
                n("⚠️ Tidal didn't allow 24-bit downloads with this login, so songs come in 16-bit. Use \"Sign in for Max quality\" in Settings to fix it.".into());
            }
        }
        Ok(stream)
    }
    pub async fn video_stream(&self, video_id: u64, quality: &str) -> Result<VideoStream> {
        self.get(
            &format!("videos/{video_id}/playbackinfopostpaywall"),
            &[("videoquality", quality.to_string()), ("playbackmode", "STREAM".into()), ("assetpresentation", "FULL".into())],
        )
        .await
    }
}

/// Errors that mean the hi-res token itself is the problem (not the track).
fn is_auth_problem(e: &anyhow::Error) -> bool {
    match e.downcast_ref::<ApiError>() {
        Some(ApiError::Status { status, .. }) => *status == 401 || *status == 403,
        Some(_) => false,
        // Getting the token failed (refused by Tidal, no refresh token).
        None => format!("{e}").contains("Max quality token") || format!("{e}").contains("Not logged in"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn rate_limit_pauses_grow_and_reset() {
        let mut t = Throttle::default();
        let start = Instant::now();
        assert_eq!(t.hit(start, None), Some(Duration::from_secs(10)));
        // Requests already in flight when the pause began don't extend it.
        assert_eq!(t.hit(start + Duration::from_secs(5), None), None);
        let later = start + Duration::from_secs(11);
        assert_eq!(t.hit(later, None), Some(Duration::from_secs(30)));
        assert_eq!(t.hit(later + Duration::from_secs(31), Some(Duration::from_secs(7))), Some(Duration::from_secs(7)));
        // A rate limit long after the last one starts again from the shortest pause.
        assert_eq!(t.hit(later + STRIKE_MEMORY + Duration::from_secs(60), None), Some(Duration::from_secs(10)));
    }

    #[test]
    fn human_durations() {
        assert_eq!(human_secs(Duration::from_secs(30)), "30 s");
        assert_eq!(human_secs(Duration::from_secs(120)), "2 min");
        assert_eq!(human_secs(Duration::from_secs(90)), "1 min 30 s");
    }

    /// Tidal answers 429 to the first three requests: all of them wait for one
    /// shared pause and then succeed, and the console hears about it once.
    #[tokio::test]
    async fn requests_wait_out_a_rate_limit() {
        let hits = Arc::new(AtomicU32::new(0));
        let h = hits.clone();
        let app = axum::Router::new().route(
            "/v1/{*rest}",
            axum::routing::get(move || {
                let h = h.clone();
                async move {
                    if h.fetch_add(1, Ordering::SeqCst) < 3 {
                        (axum::http::StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")], "{}".to_string())
                    } else {
                        (axum::http::StatusCode::OK, [("retry-after", "0")], r#"{"ok":true}"#.to_string())
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let http = reqwest::Client::new();
        let auth = AuthStore::load(dir.path().join("auth.json"), http.clone());
        let notices = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let n = notices.clone();
        let mut api = TidalApi::new(http, auth).with_notice(Arc::new(move |l| n.lock().unwrap().push(l)));
        api.base = format!("http://{addr}/v1");

        let started = Instant::now();
        let (a, b, c) = tokio::join!(api.get_value("tracks/1", &[]), api.get_value("tracks/2", &[]), api.get_value("tracks/3", &[]));
        for r in [a, b, c] {
            assert_eq!(r.unwrap()["ok"], true);
        }
        assert!(started.elapsed() >= Duration::from_millis(900));
        let notices = notices.lock().unwrap();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("Waiting 1 s"), "{}", notices[0]);
    }
}
