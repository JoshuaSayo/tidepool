//! Tidal API v1 models. Lenient on purpose: every field Tidal may omit has a
//! default, so a small API change doesn't break downloads.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtistRef {
    pub id: u64,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub picture: Option<String>,
}

impl ArtistRef {
    pub fn is_featured(&self) -> bool {
        self.kind.as_deref() == Some("FEATURED")
    }
}

/// The track's main artist. Search results carry only `artists`, not `artist`:
/// fall back to the first main artist, else the first one listed.
pub fn main_artist<'a>(artist: &'a Option<ArtistRef>, artists: &'a [ArtistRef]) -> Option<&'a ArtistRef> {
    artist
        .as_ref()
        .filter(|a| !a.name.trim().is_empty())
        .or_else(|| artists.iter().find(|a| a.kind.as_deref() == Some("MAIN")))
        .or_else(|| artists.first())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaMetadata {
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrackAlbum {
    pub id: u64,
    pub title: String,
    pub cover: Option<String>,
    pub vibrant_color: Option<String>,
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Track {
    pub id: u64,
    pub title: String,
    pub duration: u64,
    pub version: Option<String>,
    pub track_number: u32,
    pub volume_number: u32,
    pub copyright: Option<String>,
    pub bpm: Option<u32>,
    pub isrc: Option<String>,
    pub explicit: Option<bool>,
    pub audio_quality: String,
    pub allow_streaming: bool,
    pub stream_ready: bool,
    pub media_metadata: MediaMetadata,
    pub artist: Option<ArtistRef>,
    pub artists: Vec<ArtistRef>,
    pub album: TrackAlbum,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoAlbum {
    pub id: Option<u64>,
    pub title: Option<String>,
    pub cover: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Video {
    pub id: u64,
    pub title: String,
    pub volume_number: u32,
    pub track_number: u32,
    pub duration: u64,
    pub quality: Option<String>,
    pub allow_streaming: bool,
    pub explicit: Option<bool>,
    pub image_id: Option<String>,
    pub vibrant_color: Option<String>,
    pub stream_start_date: Option<String>,
    pub artist: Option<ArtistRef>,
    pub artists: Vec<ArtistRef>,
    pub album: Option<VideoAlbum>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Album {
    pub id: u64,
    pub title: String,
    pub duration: u64,
    pub number_of_tracks: u32,
    pub number_of_videos: u32,
    pub number_of_volumes: u32,
    pub release_date: Option<String>,
    pub copyright: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub version: Option<String>,
    pub url: Option<String>,
    pub cover: Option<String>,
    pub explicit: Option<bool>,
    pub upc: Option<String>,
    pub audio_quality: Option<String>,
    pub media_metadata: MediaMetadata,
    pub artist: Option<ArtistRef>,
    pub artists: Vec<ArtistRef>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Playlist {
    pub uuid: String,
    pub title: String,
    pub number_of_tracks: u32,
    pub number_of_videos: u32,
    pub description: Option<String>,
    pub duration: u64,
    pub last_updated: Option<String>,
    pub created: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub url: Option<String>,
    pub image: Option<String>,
    pub square_image: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    #[serde(default)]
    pub limit: u32,
    #[serde(default)]
    pub total_number_of_items: u32,
    #[serde(default = "Vec::new")]
    pub items: Vec<T>,
}

/// `GET /search?types=TRACKS`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchResult {
    pub tracks: Page<Track>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self { limit: 0, total_number_of_items: 0, items: Vec::new() }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Contributor {
    pub name: String,
    pub id: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CreditsEntry {
    #[serde(rename = "type")]
    pub kind: String,
    pub contributors: Vec<Contributor>,
}

/// An album/playlist/mix entry: `{ "item": {...}, "type": "track" | "video" }`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RawItem {
    pub item: Value,
    #[serde(rename = "type")]
    pub kind: String,
    pub credits: Vec<CreditsEntry>,
}

#[derive(Debug, Clone)]
pub enum Media {
    Track(Box<Track>),
    Video(Box<Video>),
}

impl Media {
    pub fn title(&self) -> &str {
        match self {
            Media::Track(t) => &t.title,
            Media::Video(v) => &v.title,
        }
    }
}

impl RawItem {
    pub fn media(&self) -> Option<Media> {
        match self.kind.as_str() {
            "video" => serde_json::from_value(self.item.clone()).ok().map(|v| Media::Video(Box::new(v))),
            _ => serde_json::from_value(self.item.clone()).ok().map(|t| Media::Track(Box::new(t))),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", default)]
pub struct FavoriteIds {
    pub playlist: Vec<String>,
    pub album: Vec<String>,
    pub video: Vec<String>,
    pub track: Vec<String>,
    pub artist: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FavoriteEntry<T> {
    pub item: T,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrackStream {
    pub track_id: u64,
    pub audio_mode: String,
    pub audio_quality: String,
    pub manifest_mime_type: String,
    pub manifest: String,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
    pub album_replay_gain: Option<f64>,
    pub album_peak_amplitude: Option<f64>,
    pub track_replay_gain: Option<f64>,
    pub track_peak_amplitude: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoStream {
    pub video_id: u64,
    pub video_quality: String,
    pub manifest_mime_type: String,
    pub manifest: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Lyrics {
    pub lyrics: Option<String>,
    pub subtitles: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AlbumReview {
    pub text: Option<String>,
}

impl AlbumReview {
    /// tiddl: strip Tidal's `[wimpLink]` markup.
    pub fn normalized_text(&self) -> String {
        let text = self.text.clone().unwrap_or_default();
        let re_pair = regex::Regex::new(r"(?is)\[wimpLink\b[^\]]*\](.*?)\[/wimpLink\]").unwrap();
        let text = re_pair.replace_all(&text, "$1");
        let re_tag = regex::Regex::new(r"(?i)\[/?wimpLink\b[^\]]*\]").unwrap();
        re_tag.replace_all(&text, "").trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_markup_is_removed() {
        let r = AlbumReview { text: Some("By [wimpLink artistId=\"1\"]Someone[/wimpLink] ok ".into()) };
        assert_eq!(r.normalized_text(), "By Someone ok");
    }

    #[test]
    fn raw_items_become_media() {
        let raw: RawItem = serde_json::from_value(serde_json::json!({
            "item": {"id": 5, "title": "Song", "trackNumber": 2, "volumeNumber": 1, "artists": [], "album": {"id": 9, "title": "A"}},
            "type": "track"
        }))
        .unwrap();
        match raw.media().unwrap() {
            Media::Track(t) => assert_eq!((t.id, t.track_number), (5, 2)),
            _ => panic!(),
        }
    }
}
