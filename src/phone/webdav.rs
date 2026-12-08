//! A small read-only WebDAV server over the library: OPTIONS, PROPFIND, GET
//! and HEAD (with byte ranges). Enough for FolderSync and Symfonium.

use std::fmt::Write as _;
use std::io::SeekFrom;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine;
use futures_util::Stream;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::{is_hidden, mtime, Phone};
use crate::server::security::same;

/// Characters kept as-is in hrefs (RFC 3986 unreserved).
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

/// JSON list of the songs this device doesn't have yet (for Tidepool for
/// Android). Hidden names never come from the library, so this can't clash.
pub const WAITING_PATH: &str = "/.tidepool-waiting";

pub fn router(phone: Arc<Phone>) -> Router {
    Router::new().fallback(handle).with_state(phone)
}

fn text(code: StatusCode, msg: &str) -> Response {
    (code, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], msg.to_string()).into_response()
}

fn unauthorized() -> Response {
    let mut r = text(StatusCode::UNAUTHORIZED, "Tidepool: wrong or missing password");
    r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"Tidepool\", charset=\"UTF-8\""));
    r
}

/// Basic auth: any user name, the phone sync password.
fn authorized(headers: &HeaderMap, password: &str) -> bool {
    if password.is_empty() {
        return false;
    }
    let Some(v) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) else { return false };
    let Some(b64) = v.strip_prefix("Basic ").or_else(|| v.strip_prefix("basic ")) else { return false };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else { return false };
    let raw = String::from_utf8_lossy(&raw);
    let given = raw.split_once(':').map(|(_, p)| p).unwrap_or("");
    same(given, password)
}

/// `/A%20B/c.flac` → `["A B", "c.flac"]`; None for anything that tries to leave the library.
pub fn segments(path: &str) -> Option<Vec<String>> {
    let mut out = vec![];
    for raw in path.split('/') {
        let seg = percent_decode_str(raw).decode_utf8().ok()?.to_string();
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(['\\', ':', '\0']) || is_hidden(&seg) {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

fn href(segs: &[String], dir: bool) -> String {
    let mut h = String::from("/");
    h.push_str(&segs.iter().map(|s| utf8_percent_encode(s, SEGMENT).to_string()).collect::<Vec<_>>().join("/"));
    if dir && !segs.is_empty() {
        h.push('/');
    }
    h
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("flac") => "audio/flac",
        Some("m4a") | Some("alac") => "audio/mp4",
        Some("mp3") => "audio/mpeg",
        Some("opus") => "audio/ogg; codecs=opus",
        Some("ogg") | Some("oga") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("aac") => "audio/aac",
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("ts") => "video/mp2t",
        Some("lrc") | Some("txt") => "text/plain; charset=utf-8",
        Some("m3u") | Some("m3u8") => "audio/x-mpegurl",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}

fn etag(meta: &std::fs::Metadata) -> String {
    format!("\"{:x}-{:x}\"", meta.len(), mtime(meta))
}

fn http_date(meta: &std::fs::Metadata) -> String {
    meta.modified().map(httpdate::fmt_http_date).unwrap_or_default()
}

fn prop_entry(out: &mut String, segs: &[String], meta: &std::fs::Metadata) {
    let dir = meta.is_dir();
    let name = segs.last().map(String::as_str).unwrap_or("Tidepool");
    let created = chrono::DateTime::<chrono::Utc>::from_timestamp(mtime(meta), 0).unwrap_or_default().to_rfc3339();
    let _ = write!(out, "<D:response><D:href>{}</D:href><D:propstat><D:prop>", xml_escape(&href(segs, dir)));
    let _ = write!(out, "<D:displayname>{}</D:displayname>", xml_escape(name));
    if dir {
        out.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
    } else {
        out.push_str("<D:resourcetype/>");
        let _ = write!(out, "<D:getcontentlength>{}</D:getcontentlength>", meta.len());
        let _ = write!(out, "<D:getcontenttype>{}</D:getcontenttype>", xml_escape(content_type(name)));
        let _ = write!(out, "<D:getetag>{}</D:getetag>", xml_escape(&etag(meta)));
    }
    let _ = write!(out, "<D:getlastmodified>{}</D:getlastmodified><D:creationdate>{created}</D:creationdate>", http_date(meta));
    out.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
}

/// The multistatus body for a PROPFIND on `segs` (depth 0, 1 or everything).
pub fn propfind_body(root: &Path, segs: &[String], depth: Option<u32>) -> Option<String> {
    let path = segs.iter().fold(root.to_path_buf(), |p, s| p.join(s));
    let meta = std::fs::metadata(&path).ok()?;
    let mut out = String::from(r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#);
    prop_entry(&mut out, segs, &meta);
    if meta.is_dir() && depth != Some(0) {
        list(&mut out, &path, segs, depth.map(|d| d.saturating_sub(1)));
    }
    out.push_str("</D:multistatus>");
    Some(out)
}

fn list(out: &mut String, dir: &Path, segs: &[String], depth_left: Option<u32>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if is_hidden(&name) {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        let mut child = segs.to_vec();
        child.push(name);
        prop_entry(out, &child, &meta);
        if meta.is_dir() && depth_left != Some(0) {
            list(out, &e.path(), &child, depth_left.map(|d| d.saturating_sub(1)));
        }
    }
}

/// `bytes=a-b` / `bytes=a-` / `bytes=-n` → inclusive range. Err when it can't be served.
pub fn parse_range(value: &str, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = value.trim().strip_prefix("bytes=") else { return Ok(None) };
    if spec.contains(',') {
        // Several ranges: just send the whole file.
        return Ok(None);
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    if len == 0 {
        return Err(());
    }
    let range = if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().map_err(|_| ())?;
        let end = if b.is_empty() { len - 1 } else { b.parse::<u64>().map_err(|_| ())?.min(len - 1) };
        if start >= len || start > end {
            return Err(());
        }
        (start, end)
    };
    Ok(Some(range))
}

/// Counts what was sent and reports a file that went out in full.
struct Tracked<S> {
    inner: S,
    sent: u64,
    expected: u64,
    done: Option<Box<dyn FnOnce() + Send>>,
}

impl<S: Stream<Item = std::io::Result<Bytes>> + Unpin> Stream for Tracked<S> {
    type Item = std::io::Result<Bytes>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let r = Pin::new(&mut self.inner).poll_next(cx);
        if let Poll::Ready(Some(Ok(b))) = &r {
            self.sent += b.len() as u64;
        }
        // The server stops asking once Content-Length bytes went out, so the
        // last chunk is the moment to report it, not the end of the stream.
        if self.sent >= self.expected && matches!(r, Poll::Ready(Some(Ok(_))) | Poll::Ready(None)) {
            if let Some(f) = self.done.take() {
                f();
            }
        }
        r
    }
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

async fn handle(State(phone): State<Arc<Phone>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request) -> Response {
    let ip = canonical(addr.ip());
    if !phone.allowed(&ip) {
        return text(StatusCode::FORBIDDEN, "Tidepool only shares your music with devices on your Tailscale network");
    }
    if !authorized(req.headers(), &phone.password()) {
        return unauthorized();
    }
    let ua = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let device = phone.seen(ip, &ua).await;
    if req.uri().path() == WAITING_PATH && req.method() == Method::GET {
        let files: Vec<serde_json::Value> = phone
            .waiting_for(device.as_deref())
            .await
            .into_iter()
            .map(|f| serde_json::json!({ "path": f.rel, "size": f.size, "mtime": f.mtime }))
            .collect();
        return axum::Json(serde_json::json!({ "files": files })).into_response();
    }
    let root = phone.library_root().await;
    let Some(segs) = segments(req.uri().path()) else { return text(StatusCode::NOT_FOUND, "Not found") };
    let path = segs.iter().fold(root.clone(), |p, s| p.join(s));

    match req.method().as_str() {
        "OPTIONS" => Response::builder()
            .status(StatusCode::OK)
            .header("DAV", "1")
            .header(header::ALLOW, "OPTIONS, GET, HEAD, PROPFIND")
            .header("MS-Author-Via", "DAV")
            .body(Body::empty())
            .unwrap(),
        "PROPFIND" => {
            let depth = match req.headers().get("depth").and_then(|v| v.to_str().ok()).map(str::trim) {
                Some("0") => Some(0),
                Some("1") => Some(1),
                _ => None,
            };
            match tokio::task::spawn_blocking(move || propfind_body(&root, &segs, depth)).await.ok().flatten() {
                Some(body) => Response::builder()
                    .status(StatusCode::MULTI_STATUS)
                    .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                    .body(Body::from(body))
                    .unwrap(),
                None => text(StatusCode::NOT_FOUND, "Not found"),
            }
        }
        "GET" | "HEAD" => {
            let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
            let head = req.method() == Method::HEAD;
            get(&phone, device.as_deref(), head, range, &path, &segs).await
        }
        _ => text(StatusCode::FORBIDDEN, "Tidepool shares your music read-only"),
    }
}

async fn get(phone: &Arc<Phone>, device: Option<&str>, head: bool, range: Option<String>, path: &PathBuf, segs: &[String]) -> Response {
    let Ok(meta) = tokio::fs::metadata(path).await else { return text(StatusCode::NOT_FOUND, "Not found") };
    if meta.is_dir() {
        return dir_page(path, segs).await;
    }
    let len = meta.len();
    let range = match range.as_deref() {
        Some(v) => match parse_range(v, len) {
            Ok(r) => r,
            Err(()) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                    .body(Body::empty())
                    .unwrap()
            }
        },
        None => None,
    };
    let (start, end) = range.unwrap_or((0, len.saturating_sub(1)));
    let count = if len == 0 { 0 } else { end - start + 1 };
    let name = segs.last().map(String::as_str).unwrap_or_default();
    let mut res = Response::builder()
        .status(if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, content_type(name))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, count)
        .header(header::LAST_MODIFIED, http_date(&meta))
        .header(header::ETAG, etag(&meta));
    if range.is_some() {
        res = res.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    if head {
        return res.body(Body::empty()).unwrap();
    }
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(e) => return text(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not read the file: {e}")),
    };
    if start > 0 && file.seek(SeekFrom::Start(start)).await.is_err() {
        return text(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the file");
    }
    // Only a request for the whole file means the phone now has it
    // (players also read bits of files to show tags).
    let whole = start == 0 && end + 1 >= len;
    let done: Option<Box<dyn FnOnce() + Send>> = match device {
        Some(device) if whole => {
            let phone = phone.clone();
            let device = device.to_string();
            let rel = segs.join("/");
            Some(Box::new(move || phone.fetched(&device, &rel, len)))
        }
        _ => None,
    };
    let stream = Tracked { inner: ReaderStream::with_capacity(file.take(count), 64 * 1024), sent: 0, expected: count, done };
    res.body(Body::from_stream(stream)).unwrap()
}

/// A local file (not through the share), with ranges for seeking: used to
/// preview old songs in "Upgrade old songs".
pub async fn serve_file(path: &Path, headers: &axum::http::HeaderMap) -> Response {
    let Ok(meta) = tokio::fs::metadata(path).await else { return text(StatusCode::NOT_FOUND, "Not found") };
    if !meta.is_file() {
        return text(StatusCode::NOT_FOUND, "Not found");
    }
    let len = meta.len();
    let range = match headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        Some(v) => match parse_range(v, len) {
            Ok(r) => r,
            Err(()) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                    .body(Body::empty())
                    .unwrap()
            }
        },
        None => None,
    };
    let (start, end) = range.unwrap_or((0, len.saturating_sub(1)));
    let count = if len == 0 { 0 } else { end - start + 1 };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(e) => return text(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not read the file: {e}")),
    };
    if start > 0 && file.seek(SeekFrom::Start(start)).await.is_err() {
        return text(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the file");
    }
    let mut res = Response::builder()
        .status(if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, content_type(&name))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, count);
    if range.is_some() {
        res = res.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    res.body(Body::from_stream(ReaderStream::with_capacity(file.take(count), 64 * 1024))).unwrap()
}

/// A plain page for checking the share in a browser.
async fn dir_page(path: &Path, segs: &[String]) -> Response {
    let mut names: Vec<(String, bool)> = vec![];
    if let Ok(mut rd) = tokio::fs::read_dir(path).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            let name = e.file_name().to_string_lossy().to_string();
            if !is_hidden(&name) {
                let dir = e.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
                names.push((name, dir));
            }
        }
    }
    names.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let title = if segs.is_empty() { "Tidepool library".to_string() } else { segs.join(" / ") };
    let mut html = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{t}</title>\
         <body style='font-family:system-ui;background:#060e1a;color:#e7eef8;padding:1rem'><h2>{t}</h2><ul>",
        t = xml_escape(&title)
    );
    if !segs.is_empty() {
        let _ = write!(html, "<li><a style='color:#8ea8ff' href='{}'>..</a></li>", href(&segs[..segs.len() - 1], true));
    }
    for (name, dir) in names {
        let mut child = segs.to_vec();
        child.push(name.clone());
        let _ = write!(
            html,
            "<li><a style='color:#8ea8ff' href='{}'>{}{}</a></li>",
            xml_escape(&href(&child, dir)),
            xml_escape(&name),
            if dir { "/" } else { "" }
        );
    }
    html.push_str("</ul></body>");
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::TiddlConfig;
    use tokio::sync::RwLock;

    #[test]
    fn paths_stay_inside_the_library() {
        assert_eq!(segments("/A%20B/c.flac").unwrap(), vec!["A B", "c.flac"]);
        assert_eq!(segments("/").unwrap(), Vec::<String>::new());
        assert!(segments("/%2e%2e/secret").is_none());
        assert!(segments("/A/../../x").is_none());
        assert!(segments("/C:%5Cwindows").is_none());
        assert!(segments("/.hidden/x").is_none());
    }

    #[test]
    fn hrefs_are_encoded() {
        let segs = vec!["AKMU (악동뮤지션)".to_string(), "Song’s #1.flac".to_string()];
        let h = href(&segs, false);
        assert!(h.starts_with("/AKMU%20%28"));
        assert!(h.ends_with("Song%E2%80%99s%20%231.flac"));
        assert_eq!(segments(&h).unwrap(), segs);
        assert_eq!(href(&segs[..1], true).chars().last(), Some('/'));
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Ok(Some((0, 99))));
        assert_eq!(parse_range("bytes=10-19", 100), Ok(Some((10, 19))));
        assert_eq!(parse_range("bytes=90-500", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=-10", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Err(()));
        assert_eq!(parse_range("bytes=0-1,5-6", 100), Ok(None));
        assert_eq!(parse_range("items=1-2", 100), Ok(None));
    }

    pub(crate) async fn server(lib: &Path, data: &Path) -> (Arc<Phone>, String) {
        let mut cfg = TiddlConfig::default();
        cfg.download.download_path = lib.display().to_string();
        let phone = Phone::load(data.join("phone.json"), Arc::new(RwLock::new(cfg)));
        phone.track_loopback.store(true, std::sync::atomic::Ordering::SeqCst);
        phone.change(|s| {
            s.enabled = true;
            s.password = "pass-word-1234".into();
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(phone.clone());
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
        });
        (phone, format!("http://{addr}"))
    }

    #[tokio::test]
    async fn phone_syncs_from_the_share() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(lib.path().join("Paramore")).unwrap();
        std::fs::write(lib.path().join("Paramore/Misery Business.flac"), vec![7u8; 1000]).unwrap();
        std::fs::write(lib.path().join("Paramore/Misery Business.lrc"), "[00:01.00] hi").unwrap();
        std::fs::write(lib.path().join("desktop.ini"), "x").unwrap();
        let (phone, base) = server(lib.path(), data.path()).await;
        let http = reqwest::Client::new();
        let propfind = reqwest::Method::from_bytes(b"PROPFIND").unwrap();

        // No password, wrong password.
        let r = http.request(propfind.clone(), format!("{base}/")).send().await.unwrap();
        assert_eq!(r.status(), 401);
        assert!(r.headers().get("www-authenticate").is_some());
        let r = http.request(propfind.clone(), format!("{base}/")).basic_auth("tidepool", Some("nope")).send().await.unwrap();
        assert_eq!(r.status(), 401);

        // Listing.
        let r = http
            .request(propfind.clone(), format!("{base}/"))
            .basic_auth("x", Some("pass-word-1234"))
            .header("Depth", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 207);
        let body = r.text().await.unwrap();
        assert!(body.contains("<D:href>/Paramore/</D:href>"));
        assert!(!body.contains("desktop.ini"));
        assert!(!body.contains("Misery"), "depth 1 lists one level");
        let r = http
            .request(propfind.clone(), format!("{base}/Paramore/"))
            .basic_auth("x", Some("pass-word-1234"))
            .header("Depth", "1")
            .send()
            .await
            .unwrap();
        let body = r.text().await.unwrap();
        assert!(body.contains("/Paramore/Misery%20Business.flac"));
        assert!(body.contains("<D:getcontentlength>1000</D:getcontentlength>"));

        // Reading tags (a range) doesn't count; the whole file does.
        let url = format!("{base}/Paramore/Misery%20Business.flac");
        let r = http.get(&url).basic_auth("x", Some("pass-word-1234")).header("Range", "bytes=0-99").send().await.unwrap();
        assert_eq!(r.status(), 206);
        assert_eq!(r.headers()["content-range"], "bytes 0-99/1000");
        assert_eq!(r.bytes().await.unwrap().len(), 100);
        let st = phone.status().await;
        assert_eq!(st["devices"][0]["waiting"], 1);
        assert_eq!(st["library"]["tracks"], 1);

        let r = http.get(&url).basic_auth("x", Some("pass-word-1234")).header("User-Agent", "FolderSync/4.3").send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(r.bytes().await.unwrap().len(), 1000);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let st = phone.status().await;
        let d = &st["devices"][0];
        assert_eq!(d["name"], "127.0.0.1");
        assert_eq!(d["app"], "FolderSync");
        assert_eq!(d["waiting"], 0);
        assert_eq!(d["onPhone"], 1);
        assert_eq!(d["recent"][0]["path"], "Paramore/Misery Business.flac");

        // A new download shows up as waiting.
        std::fs::write(lib.path().join("Paramore/Decode.flac"), vec![1u8; 10]).unwrap();
        *phone.library.lock().unwrap() = None;
        assert_eq!(phone.status().await["devices"][0]["waiting"], 1);

        // Read-only, and nothing outside the library.
        let r = http.put(&url).basic_auth("x", Some("pass-word-1234")).body("x").send().await.unwrap();
        assert_eq!(r.status(), 403);
        let r = http.get(format!("{base}/%2e%2e/phone.json")).basic_auth("x", Some("pass-word-1234")).send().await.unwrap();
        assert_eq!(r.status(), 404);
    }

    use std::time::Duration;
}
