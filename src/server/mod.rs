//! The HTTP server: Tidarr-compatible API, Tidal proxy and the embedded UI.

pub mod assets;
pub mod proxy;
pub mod routes;
pub mod security;

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, delete, get, patch, post};
use axum::{Json, Router};
use tokio::sync::RwLock;

use crate::auth::AuthStore;
use crate::config::TiddlConfig;
use crate::history::History;
use crate::paths::Paths;
use crate::queue::Queue;
use crate::sync::SyncList;
use crate::tidal::TidalApi;

pub struct AppState {
    pub paths: Paths,
    pub auth: Arc<AuthStore>,
    pub api: TidalApi,
    pub http: reqwest::Client,
    pub config: Arc<RwLock<TiddlConfig>>,
    pub queue: Arc<Queue>,
    pub history: Arc<History>,
    pub sync: Arc<SyncList>,
    pub phone: Arc<crate::phone::Phone>,
    pub laptop: Arc<crate::laptop::Laptop>,
    pub upgrade: Arc<crate::upgrade::Upgrade>,
    pub updater: Arc<crate::update::Updater>,
    pub security: security::Security,
    /// `URL_BASE`, normalised to `""` or `/something`.
    pub base_path: String,
    pub index_html: String,
    pub startup_output: String,
}

/// Normalise `URL_BASE` (`tidepool/`, `/tidepool` → `/tidepool`).
pub fn normalize_base_path(raw: &str) -> String {
    let t = raw.trim().trim_matches('/');
    if t.is_empty() {
        String::new()
    } else {
        format!("/{t}")
    }
}

async fn require_access(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let bearer =
        headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.split_whitespace().nth(1)).map(str::to_string);
    let query_key =
        req.uri().query().and_then(|q| url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "apikey").map(|(_, v)| v.into_owned()));
    let api_key = headers.get("x-api-key").and_then(|v| v.to_str().ok()).map(str::to_string).or(query_key);
    match st.security.check(bearer.as_deref(), api_key.as_deref()).await {
        Ok(()) => next.run(req).await,
        Err(msg) => (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": true, "message": msg }))).into_response(),
    }
}

async fn cors(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Origin, X-Requested-With, Content-Type, Accept, Authorization, X-Api-Key"),
    );
    res
}

pub fn router(state: Arc<AppState>) -> Router {
    use routes as r;
    let protected = Router::new()
        .route("/api/settings", get(r::settings))
        .route("/api/run-token", get(r::run_token))
        .route("/api/token", delete(r::delete_token))
        .route("/api/save", post(r::save))
        .route("/api/remove", delete(r::remove))
        .route("/api/remove-all", delete(r::remove_all))
        .route("/api/remove-finished", delete(r::remove_finished))
        .route("/api/retry-failed", post(r::retry_failed))
        .route("/api/queue/pause", post(r::pause))
        .route("/api/queue/resume", post(r::resume))
        .route("/api/queue/list", get(r::queue_list))
        .route("/api/queue/status", get(r::queue_status))
        .route("/api/rate-limit/retry-now", post(r::rate_limit_retry_now))
        .route("/api/rate-limit/stop", post(r::rate_limit_stop))
        .route("/api/single-download", post(r::single_download))
        .route("/api/retry-post-processing", post(r::retry_post_processing))
        .route("/api/stream-processing", get(r::stream_processing))
        .route("/api/stream-item-output/{id}", get(r::stream_item_output))
        .route("/api/sync/list", get(r::sync_list))
        .route("/api/sync/save", post(r::sync_save))
        .route("/api/sync/remove", delete(r::sync_remove))
        .route("/api/sync/remove-all", delete(r::sync_remove_all))
        .route("/api/sync/trigger", post(r::sync_trigger))
        .route("/api/sync/toggle/{id}", patch(r::sync_toggle))
        .route("/api/custom-css", get(r::get_custom_css).post(r::set_custom_css))
        .route("/api/tiddl/config", get(r::get_toml).post(r::set_toml))
        .route("/api/history/list", get(r::history_list).delete(r::history_flush))
        .route("/api/api-key", get(r::api_key))
        .route("/api/api-key/regenerate", post(r::api_key_regenerate))
        .route("/api/stream/sign/{id}", get(proxy::stream_sign))
        .route("/api/tidepool/hold", post(r::hold))
        .route("/api/tidepool/handoff", get(r::handoff_list))
        .route("/api/tidepool/handoff/{id}", post(r::handoff_done))
        .route("/api/tidepool/update", get(r::update_status).post(r::update_settings))
        .route("/api/tidepool/update/check", post(r::update_check))
        .route("/api/tidepool/update/install", post(r::update_install))
        .route("/api/tidepool/hires", get(r::hires_status).delete(r::hires_forget))
        .route("/api/tidepool/hires/login", post(r::hires_login))
        .route("/api/tidepool/laptop", get(r::laptop_status).post(r::laptop_settings))
        .route("/api/tidepool/laptop/sync", post(r::laptop_sync))
        .route("/api/tidepool/upgrade", get(r::upgrade_status))
        .route("/api/tidepool/upgrade/scan", post(r::upgrade_scan))
        .route("/api/tidepool/upgrade/stop", post(r::upgrade_stop))
        .route("/api/tidepool/upgrade/start", post(r::upgrade_start))
        .route("/api/tidepool/upgrade/sign", get(r::upgrade_sign))
        .route("/api/tidepool/phone", get(r::phone_status).post(r::phone_settings))
        .route("/api/tidepool/phone/devices/{key}", delete(r::phone_forget))
        .route("/api/tidepool/phone/devices/{key}/up-to-date", post(r::phone_up_to_date))
        .route("/proxy/tidal/{*rest}", any(proxy::tidal))
        .route("/proxy/{*rest}", any(r::not_implemented))
        .route("/api/lidarr/{*rest}", any(r::not_implemented))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_access));

    Router::new()
        .route("/api/auth", post(r::login))
        .route("/api/is-auth-active", get(r::is_auth_active))
        .route("/api/stream/play/{id}", get(proxy::stream_play))
        .route("/api/tidepool/upgrade/play", get(r::upgrade_play))
        .route("/custom.css", get(assets::custom_css))
        .merge(protected)
        .fallback(assets::static_or_index)
        .layer(middleware::from_fn(cors))
        .with_state(state)
}

/// `URL_BASE` support, like Tidarr: strip the prefix before routing.
pub async fn strip_base(State(base): State<String>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    if path == base {
        return Redirect::to(&format!("{base}/{query}")).into_response();
    }
    match path.strip_prefix(&base).filter(|r| r.starts_with('/')) {
        Some(rest) => {
            match format!("{rest}{query}").parse::<axum::http::Uri>() {
                Ok(uri) => *req.uri_mut() = uri,
                Err(_) => return StatusCode::BAD_REQUEST.into_response(),
            }
            next.run(req).await
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_paths() {
        assert_eq!(normalize_base_path(""), "");
        assert_eq!(normalize_base_path("/"), "");
        assert_eq!(normalize_base_path("tidepool/"), "/tidepool");
        assert_eq!(normalize_base_path("/a/b"), "/a/b");
    }
}
