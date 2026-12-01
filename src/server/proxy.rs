//! `/proxy/tidal/*` (the UI browses Tidal through the server, which adds the
//! token) and track previews (`/api/stream/sign/:id`, `/api/stream/play/:id`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use serde_json::json;

use super::AppState;

const TIDAL_BASE: &str = "https://api.tidal.com";

fn json_status(status: StatusCode, body: serde_json::Value) -> Response {
    (status, Json(body)).into_response()
}

pub async fn tidal(
    State(state): State<Arc<AppState>>,
    method: Method,
    Path(rest): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(token) = state.auth.get().await.token.filter(|t| !t.is_empty()) else {
        return json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "status": 401, "userMessage": "Authentication required. Please log in to Tidal." }),
        );
    };
    let mut target = format!("{TIDAL_BASE}/{}", rest.trim_start_matches('/'));
    if let Some(q) = uri.query() {
        target.push('?');
        target.push_str(q);
    }
    let send = |tok: String| {
        let mut req = state.http.request(method.clone(), &target).bearer_auth(tok);
        for h in [header::CONTENT_TYPE, header::ACCEPT] {
            if let Some(v) = headers.get(&h) {
                req = req.header(h, v);
            }
        }
        if matches!(method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE) && !body.is_empty() {
            req = req.body(body.clone());
        }
        req.send()
    };
    let mut res = match send(token.clone()).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("❌ [PROXY] Tidal request failed: {e}");
            return json_status(StatusCode::BAD_GATEWAY, json!({ "status": 502, "userMessage": "Failed to reach Tidal API" }));
        }
    };
    if res.status() == reqwest::StatusCode::UNAUTHORIZED {
        tracing::info!("🔑 [PROXY] Got 401, refreshing token...");
        if let Ok(new_token) = state.auth.refresh(Some(&token)).await {
            if new_token != token {
                match send(new_token).await {
                    Ok(r) => res = r,
                    Err(e) => {
                        tracing::error!("❌ [PROXY] Tidal request failed: {e}");
                        return json_status(StatusCode::BAD_GATEWAY, json!({ "status": 502, "userMessage": "Failed to reach Tidal API" }));
                    }
                }
            }
        }
    }
    forward(res, &["content-encoding", "transfer-encoding", "connection", "content-length"], None).await
}

/// Copy status, headers and body of an upstream response. With `only`, keep
/// just those headers; otherwise drop `skip`.
async fn forward(res: reqwest::Response, skip: &[&str], only: Option<&[&str]>) -> Response {
    let status = StatusCode::from_u16(res.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out = Response::builder().status(status);
    for (k, v) in res.headers() {
        let name = k.as_str().to_ascii_lowercase();
        let keep = match only {
            Some(list) => list.contains(&name.as_str()),
            None => !skip.contains(&name.as_str()),
        };
        if keep {
            if let (Ok(n), Ok(v)) = (HeaderName::from_bytes(k.as_str().as_bytes()), HeaderValue::from_bytes(v.as_bytes())) {
                out = out.header(n, v);
            }
        }
    }
    let body = if only.is_some() {
        Body::from_stream(res.bytes_stream())
    } else {
        match res.bytes().await {
            Ok(b) => Body::from(b),
            Err(_) => return json_status(StatusCode::BAD_GATEWAY, json!({ "status": 502, "userMessage": "Failed to reach Tidal API" })),
        }
    };
    out.body(body).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub async fn stream_sign(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let expires = crate::auth::now() + 300;
    let sig = state.security.sign_stream(&id, expires);
    Json(json!({ "url": format!("{}/api/stream/play/{id}?exp={expires}&sig={sig}", state.base_path) })).into_response()
}

async fn playback_url(state: &AppState, id: &str, quality: &str) -> Option<String> {
    let params = [
        ("audioquality", quality.to_string()),
        ("playbackmode", "STREAM".to_string()),
        ("assetpresentation", "FULL".to_string()),
        // Without it Tidal returns Dolby Atmos (E-AC-3), which browsers can't play
        ("immersiveaudio", "false".to_string()),
        ("countryCode", state.auth.get().await.country_code.unwrap_or_else(|| "US".into())),
    ];
    let v = state.api.get_value(&format!("tracks/{id}/playbackinfo"), &params).await.ok()?;
    if v["manifestMimeType"].as_str() != Some("application/vnd.tidal.bts") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(v["manifest"].as_str()?.trim()).ok()?;
    let m: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    m["urls"].as_array()?.first()?.as_str().map(str::to_string)
}

pub async fn stream_play(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (Some(exp), Some(sig)) = (q.get("exp"), q.get("sig")) else {
        return json_status(StatusCode::FORBIDDEN, json!({ "error": "Missing signature" }));
    };
    let expires: i64 = exp.parse().unwrap_or(0);
    if crate::auth::now() > expires {
        return json_status(StatusCode::FORBIDDEN, json!({ "error": "URL expired" }));
    }
    if !super::security::same(sig, &state.security.sign_stream(&id, expires)) {
        return json_status(StatusCode::FORBIDDEN, json!({ "error": "Invalid signature" }));
    }
    if state.auth.get().await.token.is_none() {
        return json_status(StatusCode::BAD_REQUEST, json!({ "error": "No proxy token available" }));
    }
    let mut chosen = None;
    for quality in ["LOSSLESS", "HIGH", "LOW"] {
        if let Some(u) = playback_url(&state, &id, quality).await {
            chosen = Some(u);
            break;
        }
    }
    let Some(url) = chosen else {
        return json_status(StatusCode::BAD_GATEWAY, json!({ "error": "No playable quality available" }));
    };
    let mut req = state.http.get(&url);
    if let Some(r) = headers.get(header::RANGE) {
        req = req.header(header::RANGE, r);
    }
    match req.send().await {
        Ok(res) if res.status().is_success() => {
            forward(
                res,
                &[],
                Some(&[
                    "content-type",
                    "content-length",
                    "accept-ranges",
                    "content-range",
                    "cache-control",
                    "expires",
                    "last-modified",
                    "etag",
                ]),
            )
            .await
        }
        Ok(res) => json_status(
            StatusCode::from_u16(res.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            json!({ "error": "Upstream fetch failed" }),
        ),
        Err(e) => {
            tracing::error!("Error in /api/stream/play: {e}");
            json_status(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "Internal server error" }))
        }
    }
}
