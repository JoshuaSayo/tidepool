//! `/api/*` handlers, mirroring Tidarr's Express routes so its UI works as-is.

// Handlers return `Result<Response, Response>`; boxing the error buys nothing here.
#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream::{self, Stream, StreamExt};
use serde_json::{json, Value};
use tokio_stream::wrappers::{BroadcastStream, ReceiverStream};

use super::AppState;
use crate::auth::PollResult;
use crate::queue::Item;
use crate::sync::SyncItem;

type ApiResult = Result<Response, Response>;

fn bad_request(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg.into() }))).into_response()
}

fn server_error(context: &str, e: impl std::fmt::Display) -> Response {
    tracing::error!("❌ Failed to {context}: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": true, "message": format!("Failed to {context}: {e}") }))).into_response()
}

fn status(code: StatusCode) -> Response {
    code.into_response()
}

/// Parse a JSON body whatever its content type, and check required fields.
fn body(bytes: &Bytes, required: &[&str]) -> Result<serde_json::Map<String, Value>, Response> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| bad_request("Request body must be a valid JSON object"))?;
    let Value::Object(map) = v else { return Err(bad_request("Request body must be a valid JSON object")) };
    let missing: Vec<&str> = required.iter().copied().filter(|f| !map.contains_key(*f)).collect();
    if !missing.is_empty() {
        return Err(bad_request(format!("Missing required field(s): {}", missing.join(", "))));
    }
    Ok(map)
}

fn id_field(map: &serde_json::Map<String, Value>) -> Result<String, Response> {
    match map.get("id") {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(bad_request("Invalid id")),
    }
}

/// The UI shows the first URL in a login message as the sign-in link, so error
/// messages must not contain any.
fn without_urls(msg: &str) -> String {
    regex::Regex::new(r"\(?https?://[^\s)]+\)?:?").expect("valid regex").replace_all(msg, "Tidal").into_owned()
}

fn sse_event(data: String) -> Result<Event, Infallible> {
    Ok(Event::default().data(data))
}

// ---- auth ---------------------------------------------------------------

pub async fn login(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["password"])?;
    let password = map.get("password").and_then(Value::as_str).unwrap_or("");
    if !st.security.password_ok(password) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        return Ok((StatusCode::UNAUTHORIZED, Json(json!({ "error": true, "message": "Invalid credentials" }))).into_response());
    }
    Ok(Json(json!({ "accessGranted": true, "token": st.security.issue_token() })).into_response())
}

pub async fn is_auth_active(State(st): State<Arc<AppState>>) -> Response {
    let active = st.security.auth_active();
    Json(json!({ "isAuthActive": active, "authType": if active { json!("password") } else { Value::Null } })).into_response()
}

// ---- settings & Tidal login --------------------------------------------

pub async fn settings(State(st): State<Arc<AppState>>) -> Response {
    // Re-read config.toml so edits made outside the app show up, like Tidarr.
    let loaded = crate::config::load(&st.paths.config_toml);
    *st.config.write().await = loaded.config.clone();
    let auth = st.auth.get().await;
    let mut tiddl_config = loaded.raw.clone();
    if let Value::Object(m) = &mut tiddl_config {
        if auth.is_logged_in() {
            m.insert("auth".into(), json!({ "user_id": auth.user_id, "country_code": auth.country_code, "expires_at": auth.expires_at }));
        }
    }
    let mut out = json!({
        "output": st.startup_output,
        "parameters": crate::settings::parameters(),
        "noToken": !auth.is_logged_in(),
        "tiddl_config": tiddl_config,
    });
    if !loaded.errors.is_empty() {
        out["configErrors"] = json!(loaded.errors);
    }
    Json(out).into_response()
}

/// Tidal device login, streamed to the UI. The UI shows the first URL it sees
/// and reloads once a message contains "Authenticated!".
pub async fn run_token(State(st): State<Arc<AppState>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(16);
    tokio::spawn(async move {
        tracing::info!("🔑 User requested new Tidal authentication ...");
        let dev = match st.auth.start_device_login().await {
            Ok(d) => d,
            Err(e) => {
                let _ = tx.send(without_urls(&format!("AuthError: could not reach Tidal to start the login: {e:#}"))).await;
                return;
            }
        };
        let uri = if dev.verification_uri_complete.starts_with("http") {
            dev.verification_uri_complete.clone()
        } else {
            format!("https://{}", dev.verification_uri_complete)
        };
        let _ = tx.send(format!("Go to {uri} and enter code {} to sign in to Tidal", dev.user_code)).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(dev.expires_in.max(30));
        let interval = Duration::from_secs(dev.interval.clamp(1, 30));
        loop {
            tokio::time::sleep(interval).await;
            if tx.is_closed() {
                return;
            }
            if tokio::time::Instant::now() > deadline {
                let _ = tx.send("AuthError: the login link expired, please try again".into()).await;
                return;
            }
            match st.auth.poll_device_login(&dev.device_code).await {
                Ok(PollResult::Pending) => continue,
                Ok(PollResult::Expired) => {
                    let _ = tx.send("AuthError: the login link expired, please try again".into()).await;
                    return;
                }
                Ok(PollResult::Done) => {
                    tracing::info!("✅ Authenticated with Tidal");
                    let _ = tx.send(format!("Authenticated! Token saved to {}", st.paths.auth_json.display())).await;
                    return;
                }
                Err(e) => {
                    let msg = without_urls(&format!("{e:#}"));
                    let _ = tx.send(if msg.contains("AuthError") { msg } else { format!("AuthError: {msg}") }).await;
                    return;
                }
            }
        }
    });
    Sse::new(ReceiverStream::new(rx).map(sse_event)).keep_alive(KeepAlive::default())
}

pub async fn delete_token(State(st): State<Arc<AppState>>) -> ApiResult {
    st.auth.logout().await.map_err(|e| server_error("delete token", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

// ---- queue ----------------------------------------------------------------

const VALID_TYPES: [&str; 8] = ["album", "track", "video", "playlist", "mix", "artist", "favorite_tracks", "favorite_albums"];

pub async fn save(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["item"])?;
    let mut item: Item = serde_json::from_value(map["item"].clone()).map_err(|e| bad_request(format!("Invalid item: {e}")))?;
    if item.id.trim().is_empty() {
        return Err(bad_request("Invalid item"));
    }
    let valid = VALID_TYPES.contains(&item.kind.as_str()) || item.kind.starts_with("favorite_");
    if !valid {
        return Err(bad_request("Invalid item"));
    }
    if item.quality.as_deref().unwrap_or("").is_empty() {
        item.quality = Some(st.config.read().await.download.track_quality.clone());
    }
    let lock = crate::settings::env("LOCK_QUALITY");
    if !lock.is_empty() {
        item.quality = Some(lock);
    }
    item.status = "queue_download".into();
    st.queue.add(item).await;
    Ok(status(StatusCode::CREATED))
}

pub async fn remove(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let id = id_field(&body(&raw, &["id"])?)?;
    st.queue.remove(&id).await;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn remove_all(State(st): State<Arc<AppState>>) -> Response {
    st.queue.remove_all().await;
    status(StatusCode::NO_CONTENT)
}

pub async fn remove_finished(State(st): State<Arc<AppState>>) -> Response {
    st.queue.remove_finished().await;
    status(StatusCode::NO_CONTENT)
}

pub async fn retry_failed(State(st): State<Arc<AppState>>) -> Response {
    st.queue.retry_failed().await;
    status(StatusCode::NO_CONTENT)
}

pub async fn pause(State(st): State<Arc<AppState>>) -> Response {
    st.queue.pause().await;
    status(StatusCode::NO_CONTENT)
}

pub async fn resume(State(st): State<Arc<AppState>>) -> Response {
    st.queue.resume().await;
    status(StatusCode::NO_CONTENT)
}

pub async fn rate_limit_retry_now(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let id = id_field(&body(&raw, &["id"])?)?;
    st.queue.retry_rate_limited_now(&id).await.map_err(|e| server_error("rate limit retry now", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn rate_limit_stop(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let id = id_field(&body(&raw, &["id"])?)?;
    st.queue.stop_rate_limited(&id).await.map_err(|e| server_error("rate limit stop", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn single_download(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let id = id_field(&body(&raw, &["id"])?)?;
    st.queue.single_download(&id).await.map_err(|e| server_error("single download", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn retry_post_processing(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let id = id_field(&body(&raw, &["id"])?)?;
    st.queue.retry_post_processing(&id).await.map_err(|e| server_error("retry post-processing", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn queue_list(State(st): State<Arc<AppState>>, Query(q): Query<HashMap<String, String>>) -> Response {
    let mut all = st.queue.items().await;
    all.reverse();
    let offset: usize = q.get("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
    let limit: Option<usize> = q.get("limit").and_then(|v| v.parse().ok()).filter(|l| *l > 0);
    let total = all.len();
    let page: Vec<Item> = all.into_iter().skip(offset).take(limit.unwrap_or(usize::MAX)).collect();
    Json(json!({ "total": total, "offset": offset, "limit": limit, "queue": page })).into_response()
}

pub async fn queue_status(State(st): State<Arc<AppState>>) -> Response {
    Json(st.queue.status().await).into_response()
}

pub async fn stream_processing(State(st): State<Arc<AppState>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.queue.list_tx.subscribe();
    let first = st.queue.snapshot_payload().await;
    let updates = BroadcastStream::new(rx).filter_map(|m| async move { m.ok() });
    let s = stream::once(async move { first }).chain(updates).map(sse_event);
    Sse::new(s).keep_alive(KeepAlive::default())
}

pub async fn stream_item_output(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.queue.output_tx.subscribe();
    let output = st.queue.output(&id).await;
    let first = json!({ "id": id, "output": output }).to_string();
    let wanted = id.clone();
    let updates = BroadcastStream::new(rx).filter_map(move |m| {
        let wanted = wanted.clone();
        async move {
            match m {
                Ok(ev) if ev.id == wanted => Some(json!({ "id": ev.id, "output": ev.output }).to_string()),
                _ => None,
            }
        }
    });
    let s = stream::once(async move { first }).chain(updates).map(sse_event);
    Sse::new(s).keep_alive(KeepAlive::default())
}

// ---- sync -----------------------------------------------------------------

pub async fn sync_list(State(st): State<Arc<AppState>>) -> Response {
    Json(st.sync.list().await).into_response()
}

pub async fn sync_save(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["item"])?;
    let item: SyncItem = serde_json::from_value(map["item"].clone()).map_err(|e| bad_request(format!("Invalid item: {e}")))?;
    st.sync.add(item).await.map_err(|e| server_error("add item to sync list", e))?;
    Ok(status(StatusCode::CREATED))
}

pub async fn sync_remove(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let id = id_field(&body(&raw, &["id"])?)?;
    st.sync.remove(&id).await.map_err(|e| server_error("remove item from sync list", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn sync_remove_all(State(st): State<Arc<AppState>>) -> ApiResult {
    st.sync.remove_all().await.map_err(|e| server_error("remove all items from sync list", e))?;
    Ok(status(StatusCode::NO_CONTENT))
}

pub async fn sync_trigger(State(st): State<Arc<AppState>>) -> Response {
    let sync = st.sync.clone();
    tokio::spawn(async move { sync.run().await });
    status(StatusCode::ACCEPTED)
}

pub async fn sync_toggle(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult {
    let paused = st.sync.toggle(&id).await.map_err(|e| server_error("toggle sync item pause", e))?;
    Ok(Json(json!({ "paused": paused })).into_response())
}

// ---- custom CSS, config.toml, history, API key ---------------------------

pub async fn get_custom_css(State(st): State<Arc<AppState>>) -> Response {
    let css = tokio::fs::read_to_string(&st.paths.custom_css).await.unwrap_or_default();
    Json(json!({ "css": css })).into_response()
}

pub async fn set_custom_css(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["css"])?;
    let Some(css) = map["css"].as_str() else { return Err(bad_request("CSS content must be a string")) };
    tokio::fs::write(&st.paths.custom_css, css).await.map_err(|e| server_error("save custom CSS", e))?;
    Ok(Json(json!({ "success": true, "message": "Custom CSS saved successfully" })).into_response())
}

pub async fn get_toml(State(st): State<Arc<AppState>>) -> Response {
    let toml = tokio::fs::read_to_string(&st.paths.config_toml).await.unwrap_or_default();
    Json(json!({ "toml": toml })).into_response()
}

pub async fn set_toml(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["toml"])?;
    let Some(text) = map["toml"].as_str() else { return Err(bad_request("TOML content must be a string")) };
    tokio::fs::write(&st.paths.config_toml, text).await.map_err(|e| server_error("save Tiddl config", e))?;
    let loaded = crate::config::parse(text);
    *st.config.write().await = loaded.config;
    Ok(Json(json!({ "success": true, "message": "Tiddl config saved successfully" })).into_response())
}

pub async fn history_list(State(st): State<Arc<AppState>>) -> Response {
    Json(st.history.list().await).into_response()
}

pub async fn history_flush(State(st): State<Arc<AppState>>) -> Response {
    st.history.flush().await;
    status(StatusCode::NO_CONTENT)
}

pub async fn api_key(State(st): State<Arc<AppState>>) -> Response {
    Json(json!({ "apiKey": st.security.api_key().await })).into_response()
}

pub async fn api_key_regenerate(State(st): State<Arc<AppState>>) -> ApiResult {
    let k = st.security.regenerate_api_key().await.map_err(|e| server_error("regenerate API key", e))?;
    Ok(Json(json!({ "apiKey": k })).into_response())
}

pub async fn not_implemented() -> Response {
    (StatusCode::NOT_IMPLEMENTED, Json(json!({ "error": true, "message": "This feature is not available in Tidepool yet." })))
        .into_response()
}

// ---- Android (Tidepool only) ----

/// Downloads the Android app should copy to the SD card itself.
pub async fn handoff_list(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(Value::Array(st.queue.handoffs()))
}

/// `{ moved, failed: [{ file, error }], error }` from the Android app.
pub async fn handoff_done(State(st): State<Arc<AppState>>, Path(id): Path<String>, raw: Bytes) -> ApiResult {
    let result: crate::queue::HandoffResult =
        serde_json::from_slice(&raw).map_err(|_| bad_request("Request body must be a valid JSON object"))?;
    let ok = st.queue.finish_handoff(&id, result);
    Ok(Json(json!({ "ok": ok })).into_response())
}

/// `{ "reason": "Waiting for Wi-Fi" }` holds downloads, `{ "reason": null }` releases them.
pub async fn hold(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &[])?;
    let reason = map.get("reason").and_then(Value::as_str).map(str::to_string);
    st.queue.set_hold(reason).await;
    Ok(Json(st.queue.status().await).into_response())
}

pub async fn laptop_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(st.laptop.status())
}

/// `{ enabled, url, password, intervalMinutes }`, any of them.
pub async fn laptop_settings(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &[])?;
    st.laptop.update(&map);
    Ok(Json(st.laptop.status()).into_response())
}

/// Copy now; `{ "confirm": true }` allows a big first copy.
pub async fn laptop_sync(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = if raw.is_empty() { Default::default() } else { body(&raw, &[])? };
    let confirm = map.get("confirm").and_then(Value::as_bool).unwrap_or(false);
    st.laptop.run_now(confirm);
    Ok(Json(st.laptop.status()).into_response())
}

// ---- Updates (Tidepool) ----

pub async fn update_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(st.updater.status())
}

/// `{ "auto": bool }`
pub async fn update_settings(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["auto"])?;
    st.updater.set_auto(map.get("auto").and_then(Value::as_bool).unwrap_or(true));
    Ok(Json(st.updater.status()).into_response())
}

pub async fn update_check(State(st): State<Arc<AppState>>) -> Json<Value> {
    let _ = st.updater.check().await;
    Json(st.updater.status())
}

/// Install now (PC): downloads, then restarts without waiting for downloads.
pub async fn update_install(State(st): State<Arc<AppState>>) -> ApiResult {
    let updater = st.updater.clone();
    if !updater.status()["available"].as_bool().unwrap_or(false) {
        let _ = updater.check().await;
    }
    tokio::spawn(async move {
        if let Err(e) = updater.install(true).await {
            tracing::warn!("Update failed: {e:#}");
        }
    });
    Ok(Json(st.updater.status()).into_response())
}

// ---- Max quality sign-in (Tidepool) ----

async fn hires_json(st: &AppState) -> Value {
    json!(st.auth.hires_status().await)
}

/// `{ state, error? }`: see `auth::HiresStatus`.
pub async fn hires_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(hires_json(&st).await)
}

/// No body: start a sign-in, `{ url }` to open. `{ "redirect": "<url>" }`:
/// finish it with the address Tidal opened after signing in.
pub async fn hires_login(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = if raw.is_empty() { Default::default() } else { body(&raw, &[])? };
    match map.get("redirect").and_then(Value::as_str) {
        None => Ok(Json(json!({ "url": st.auth.start_hires_login() })).into_response()),
        Some(redirect) => match st.auth.finish_hires_login(redirect).await {
            Ok(()) => Ok(Json(hires_json(&st).await).into_response()),
            Err(e) => Err(bad_request(format!("{e:#}"))),
        },
    }
}

pub async fn hires_forget(State(st): State<Arc<AppState>>) -> ApiResult {
    st.auth.forget_hires_login().await.map_err(|e| server_error("remove the Max quality sign-in", e))?;
    Ok(Json(hires_json(&st).await).into_response())
}

// ---- Upgrade old songs (Tidepool, Android) ----

pub async fn upgrade_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(st.upgrade.status())
}

/// `{ "fresh": true }` looks up songs searched before again.
pub async fn upgrade_scan(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = if raw.is_empty() { Default::default() } else { body(&raw, &[])? };
    let fresh = map.get("fresh").and_then(Value::as_bool).unwrap_or(false);
    let include_cd = map.get("includeCd").and_then(Value::as_bool).unwrap_or(false);
    st.upgrade.scan(fresh, include_cd).map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(st.upgrade.status()).into_response())
}

pub async fn upgrade_stop(State(st): State<Arc<AppState>>) -> Json<Value> {
    st.upgrade.stop();
    Json(st.upgrade.status())
}

/// `{ "paths": [old file, ...] }`: queue these matches.
pub async fn upgrade_start(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &["paths"])?;
    let paths: Vec<String> =
        map["paths"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    let queued = st.upgrade.start(&paths).await;
    Ok(Json(json!({ "queued": queued })).into_response())
}

/// A short-lived link to play an old file in the review list (`?path=`).
pub async fn upgrade_sign(State(st): State<Arc<AppState>>, Query(q): Query<HashMap<String, String>>) -> ApiResult {
    let path = q.get("path").cloned().unwrap_or_default();
    if !st.upgrade.listed(&path) {
        return Err(bad_request("Not in the list"));
    }
    let expires = crate::auth::now() + 600;
    let sig = st.security.sign_stream(&path, expires);
    let url = format!(
        "{}/api/tidepool/upgrade/play?path={}&exp={expires}&sig={sig}",
        st.base_path,
        url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
    );
    Ok(Json(json!({ "url": url })).into_response())
}

/// Plays an old file from the review list (signed link, ranges for seeking).
pub async fn upgrade_play(State(st): State<Arc<AppState>>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let (Some(path), Some(exp), Some(sig)) = (q.get("path"), q.get("exp"), q.get("sig")) else {
        return status(StatusCode::FORBIDDEN);
    };
    let expires: i64 = exp.parse().unwrap_or(0);
    if crate::auth::now() > expires
        || !crate::server::security::same(sig, &st.security.sign_stream(path, expires))
        || !st.upgrade.listed(path)
    {
        return status(StatusCode::FORBIDDEN);
    }
    crate::phone::webdav::serve_file(std::path::Path::new(path), &headers).await
}

// ---- Phone sync (Tidepool only) ----

pub async fn phone_status(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(st.phone.status().await)
}

/// `{ "enabled": true }` and/or `{ "newPassword": true }`.
pub async fn phone_settings(State(st): State<Arc<AppState>>, raw: Bytes) -> ApiResult {
    let map = body(&raw, &[])?;
    if let Some(on) = map.get("enabled").and_then(Value::as_bool) {
        st.phone.set_enabled(on).await;
    }
    if map.get("newPassword").and_then(Value::as_bool) == Some(true) {
        st.phone.regenerate_password();
    }
    Ok(Json(st.phone.status().await).into_response())
}

pub async fn phone_up_to_date(State(st): State<Arc<AppState>>, Path(key): Path<String>) -> ApiResult {
    if !st.phone.mark_up_to_date(&key) {
        return Err(status(StatusCode::NOT_FOUND));
    }
    Ok(Json(st.phone.status().await).into_response())
}

pub async fn phone_forget(State(st): State<Arc<AppState>>, Path(key): Path<String>) -> ApiResult {
    if !st.phone.forget(&key) {
        return Err(status(StatusCode::NOT_FOUND));
    }
    Ok(Json(st.phone.status().await).into_response())
}

#[cfg(test)]
mod tests {
    #[test]
    fn errors_have_no_links() {
        let m = super::without_urls(
            "AuthError: error sending request for url (https://auth.tidal.com/v1/oauth2/device_authorization): tunnel error",
        );
        assert!(!m.contains("http"), "{m}");
    }
}
