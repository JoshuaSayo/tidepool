//! Tidal API client: the endpoints tiddl uses, with token refresh on 401.

pub mod models;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::auth::AuthStore;
use models::*;

pub const API_URL: &str = "https://api.tidal.com/v1";
const PAGE_LIMIT: u32 = 100;
const MAX_RETRIES: u32 = 5;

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

#[derive(Clone)]
pub struct TidalApi {
    pub http: reqwest::Client,
    pub auth: Arc<AuthStore>,
}

impl TidalApi {
    pub fn new(http: reqwest::Client, auth: Arc<AuthStore>) -> Self {
        Self { http, auth }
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
        let mut refreshed = false;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let token = self.auth.get().await.token.unwrap_or_default();
            let res = self
                .http
                .get(format!("{API_URL}/{endpoint}"))
                .bearer_auth(&token)
                .header("Accept", "application/json")
                .query(params)
                .send()
                .await;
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
                self.auth.refresh(Some(&token)).await?;
                continue;
            }
            if status == 429 {
                return Err(ApiError::RateLimited.into());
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
    pub async fn track_stream(&self, track_id: u64, quality: &str, stereo_only: bool) -> Result<TrackStream> {
        let mut params =
            vec![("audioquality", quality.to_string()), ("playbackmode", "STREAM".into()), ("assetpresentation", "FULL".into())];
        if stereo_only {
            params.push(("immersiveaudio", "false".into()));
        }
        self.get(&format!("tracks/{track_id}/playbackinfopostpaywall"), &params).await
    }
    pub async fn video_stream(&self, video_id: u64, quality: &str) -> Result<VideoStream> {
        self.get(
            &format!("videos/{video_id}/playbackinfopostpaywall"),
            &[("videoquality", quality.to_string()), ("playbackmode", "STREAM".into()), ("assetpresentation", "FULL".into())],
        )
        .await
    }
}
