//! Turning Tidal playback manifests into download URLs (tiddl `parse.py`).

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde::Deserialize;

use crate::tidal::models::{TrackStream, VideoStream};

const DOLBY_CODECS: [&str; 2] = ["eac3", "ac4"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BtsManifest {
    #[serde(default)]
    codecs: String,
    #[serde(default)]
    encryption_type: Option<String>,
    urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackUrls {
    pub urls: Vec<String>,
    /// `.flac` or `.m4a`
    pub extension: &'static str,
    pub codecs: String,
}

fn decode_b64(s: &str) -> Result<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(s.trim())?;
    Ok(String::from_utf8(bytes)?)
}

/// Parse a DASH MPD the way tiddl does: one representation, `$Number$` from 0
/// (the init segment) to the number of timeline segments.
pub fn parse_mpd(xml: &str) -> Result<(Vec<String>, String)> {
    let doc = roxmltree::Document::parse(xml)?;
    let rep = doc.descendants().find(|n| n.has_tag_name("Representation")).ok_or_else(|| anyhow!("Representation element not found"))?;
    let codecs = rep.attribute("codecs").unwrap_or("").to_string();
    let seg = rep
        .descendants()
        .find(|n| n.has_tag_name("SegmentTemplate"))
        .or_else(|| rep.parent().and_then(|p| p.children().find(|n| n.has_tag_name("SegmentTemplate"))))
        .ok_or_else(|| anyhow!("SegmentTemplate element not found"))?;
    let media = seg.attribute("media").ok_or_else(|| anyhow!("No `media` attribute in SegmentTemplate"))?;
    let mut total = 0u64;
    let mut found = false;
    for s in seg.descendants().filter(|n| n.has_tag_name("S")) {
        found = true;
        total += 1;
        if let Some(r) = s.attribute("r") {
            total += r.parse::<u64>().unwrap_or(0);
        }
    }
    if !found {
        bail!("SegmentTimeline elements not found");
    }
    let urls = (0..=total).map(|i| media.replace("$Number$", &i.to_string())).collect();
    Ok((urls, codecs))
}

pub fn parse_track_stream(stream: &TrackStream) -> Result<TrackUrls> {
    let manifest = decode_b64(&stream.manifest)?;
    let (urls, codecs) = match stream.manifest_mime_type.as_str() {
        "application/vnd.tidal.bts" => {
            let m: BtsManifest = serde_json::from_str(&manifest)?;
            if let Some(enc) = m.encryption_type.as_deref() {
                if !enc.eq_ignore_ascii_case("NONE") {
                    bail!("Encrypted stream ({enc}) is not supported");
                }
            }
            (m.urls, m.codecs)
        }
        "application/dash+xml" => parse_mpd(&manifest)?,
        other => bail!("Unknown manifest type `{other}`"),
    };
    let codecs_lc = codecs.to_lowercase();
    let extension = if codecs_lc == "flac" {
        if stream.audio_quality == "HI_RES_LOSSLESS" {
            ".m4a"
        } else {
            ".flac"
        }
    } else if codecs_lc.starts_with("mp4") || DOLBY_CODECS.contains(&codecs_lc.as_str()) {
        ".m4a"
    } else {
        bail!("Unknown codecs `{codecs}` (trackId {})", stream.track_id);
    };
    Ok(TrackUrls { urls, extension, codecs })
}

#[derive(Debug, Deserialize)]
struct VideoManifest {
    urls: Vec<String>,
}

/// Resolve the HLS playlists of a video and return its segment URLs (highest quality).
pub async fn video_segment_urls(http: &reqwest::Client, stream: &VideoStream) -> Result<Vec<String>> {
    let manifest = decode_b64(&stream.manifest)?;
    let m: VideoManifest = serde_json::from_str(&manifest)?;
    let master_url = m.urls.first().ok_or_else(|| anyhow!("Video manifest has no URL"))?;
    let master = http.get(master_url).send().await?.error_for_status()?.text().await?;
    let variant = hls_uris(&master).pop().ok_or_else(|| anyhow!("M3U8 playlist has no variants"))?;
    let variant_url = resolve(master_url, &variant)?;
    let media = http.get(&variant_url).send().await?.error_for_status()?.text().await?;
    let urls: Vec<String> = hls_uris(&media).iter().filter_map(|u| resolve(&variant_url, u).ok()).collect();
    if urls.is_empty() {
        bail!("M3U8 playlist is empty");
    }
    Ok(urls)
}

/// URI lines of an M3U8 playlist (non-empty lines not starting with `#`).
pub fn hls_uris(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
}

fn resolve(base: &str, uri: &str) -> Result<String> {
    Ok(url::Url::parse(base)?.join(uri)?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MPD: &str = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011"><Period><AdaptationSet mimeType="audio/mp4">
<Representation id="FLAC,192000,24" codecs="flac" bandwidth="1">
<SegmentTemplate timescale="192000" initialization="https://x/0.mp4" media="https://x/$Number$.mp4" startNumber="1">
<SegmentTimeline><S d="768000" r="2"/><S d="100"/></SegmentTimeline></SegmentTemplate>
</Representation></AdaptationSet></Period></MPD>"#;

    #[test]
    fn mpd_urls_include_init_segment() {
        let (urls, codecs) = parse_mpd(MPD).unwrap();
        assert_eq!(codecs, "flac");
        assert_eq!(urls.len(), 5);
        assert_eq!(urls[0], "https://x/0.mp4");
        assert_eq!(urls[4], "https://x/4.mp4");
    }

    #[test]
    fn bts_lossless_is_flac() {
        let manifest = base64::engine::general_purpose::STANDARD
            .encode(r#"{"mimeType":"audio/flac","codecs":"flac","encryptionType":"NONE","urls":["https://a/b.flac"]}"#);
        let s = TrackStream {
            manifest,
            manifest_mime_type: "application/vnd.tidal.bts".into(),
            audio_quality: "LOSSLESS".into(),
            ..Default::default()
        };
        let r = parse_track_stream(&s).unwrap();
        assert_eq!(r.extension, ".flac");
        assert_eq!(r.urls, vec!["https://a/b.flac"]);
    }

    #[test]
    fn dash_hires_is_m4a_container() {
        let s = TrackStream {
            manifest: base64::engine::general_purpose::STANDARD.encode(MPD),
            manifest_mime_type: "application/dash+xml".into(),
            audio_quality: "HI_RES_LOSSLESS".into(),
            ..Default::default()
        };
        assert_eq!(parse_track_stream(&s).unwrap().extension, ".m4a");
    }

    #[test]
    fn hls_lines() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2\nhigh.m3u8\n";
        assert_eq!(hls_uris(m), vec!["low.m3u8", "high.m3u8"]);
        assert_eq!(resolve("https://h/a/master.m3u8", "high.m3u8").unwrap(), "https://h/a/high.m3u8");
    }
}
