//! The web UI, embedded in the binary at build time from `ui/dist`.

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

use super::AppState;

#[derive(rust_embed::Embed)]
#[folder = "ui/dist"]
struct Ui;

/// `index.html` with `<base href>` pointing at `URL_BASE`, like Tidarr.
pub fn index_html(base_path: &str) -> String {
    let raw = Ui::get("index.html").map(|f| String::from_utf8_lossy(&f.data).into_owned()).unwrap_or_else(|| {
        "<!doctype html><title>Tidepool</title><p>The web UI was not built into this binary. Run <code>pnpm build</code> in <code>ui/</code> and rebuild.</p>".into()
    });
    let re = regex::Regex::new(r#"<base\s+href="[^"]*"\s*/?>"#).expect("valid regex");
    re.replace(&raw, format!(r#"<base href="{base_path}/" />"#).as_str()).into_owned()
}

fn index(state: &AppState) -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], state.index_html.clone()).into_response()
}

pub async fn custom_css(State(state): State<Arc<AppState>>) -> Response {
    let css = tokio::fs::read_to_string(&state.paths.custom_css).await.unwrap_or_default();
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], css).into_response()
}

pub async fn static_or_index(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") || path.starts_with("proxy/") {
        return (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({ "error": true, "message": "Not found" }))).into_response();
    }
    if path.is_empty() || path == "index.html" {
        return index(&state);
    }
    match Ui::get(path) {
        Some(file) => {
            let mime = file.metadata.mimetype().to_string();
            let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "public, max-age=3600" };
            Response::builder()
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, cache)
                .body(Body::from(file.data.into_owned()))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        None => index(&state),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base_href_is_rewritten() {
        let html = super::index_html("/tidepool");
        assert!(html.contains(r#"<base href="/tidepool/" />"#) || !html.contains("<base"), "{html}");
    }
}
