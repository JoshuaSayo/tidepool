//! Writing tags into downloaded files (tiddl `metadata/track.py` and `video.py`).

use std::path::Path;

use anyhow::{bail, Result};
use lofty::config::WriteOptions;
use lofty::mp4::{Atom, AtomData, AtomIdent, DataType, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::OggPictureStorage;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{Accessor, TagExt};
use unicode_normalization::UnicodeNormalization;

use crate::tidal::models::{CreditsEntry, Track, Video};

#[derive(Debug, Default, Clone)]
pub struct TrackMeta {
    pub title: String,
    pub track_number: u32,
    pub disc_number: u32,
    pub copyright: Option<String>,
    pub album_artist: String,
    pub artists: Vec<String>,
    pub album_title: String,
    /// `YYYY-MM-DD` or empty
    pub date: String,
    pub isrc: String,
    pub bpm: Option<u32>,
    pub lyrics: Option<String>,
    pub credits: Vec<CreditsEntry>,
    pub cover: Option<Vec<u8>>,
    pub comment: String,
}

impl TrackMeta {
    pub fn from_track(track: &Track) -> Self {
        let title = match track.version.as_deref() {
            Some(v) if !v.is_empty() => format!("{} ({v})", track.title),
            _ => track.title.clone(),
        };
        let mut artists: Vec<String> = track.artists.iter().map(|a| a.name.trim().to_string()).collect();
        artists.sort();
        Self {
            title,
            track_number: track.track_number,
            disc_number: track.volume_number,
            copyright: track.copyright.clone(),
            artists,
            album_title: track.album.title.clone(),
            isrc: track.isrc.clone().unwrap_or_default(),
            bpm: track.bpm.filter(|b| *b > 0),
            ..Default::default()
        }
    }
}

/// Sort contributors by surname and make keys safe Vorbis field names (tiddl).
fn normalize_credits(entries: &[CreditsEntry]) -> Vec<(String, Vec<String>)> {
    entries
        .iter()
        .filter_map(|e| {
            let key: String = e.kind.to_uppercase().nfkd().filter(|c| c.is_ascii() && *c != '=').collect::<String>().trim().to_string();
            if key.is_empty() {
                return None;
            }
            let mut names: Vec<String> = e.contributors.iter().map(|c| c.name.clone()).collect();
            names.sort_by_key(|n| n.split_whitespace().last().unwrap_or("").to_lowercase());
            Some((key, names))
        })
        .collect()
}

fn front_cover(data: &[u8]) -> Picture {
    let mime = if data.starts_with(&[0x89, b'P', b'N', b'G']) { MimeType::Png } else { MimeType::Jpeg };
    Picture::unchecked(data.to_vec()).pic_type(PictureType::CoverFront).mime_type(mime).build()
}

pub fn write_track_tags(path: &Path, m: &TrackMeta) -> Result<()> {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("flac") => write_flac(path, m),
        Some("m4a") | Some("mp4") => write_m4a(path, m),
        other => bail!("Unsupported file extension: {:?}", other),
    }
}

fn write_flac(path: &Path, m: &TrackMeta) -> Result<()> {
    let mut vc = VorbisComments::default();
    let mut put = |k: &str, v: &str| {
        if !v.is_empty() {
            vc.push(k.to_string(), v.to_string())
        }
    };
    put("TITLE", &m.title);
    put("TRACKNUMBER", &m.track_number.to_string());
    put("DISCNUMBER", &m.disc_number.to_string());
    put("ALBUM", &m.album_title);
    put("ALBUMARTIST", &m.album_artist);
    for a in &m.artists {
        put("ARTIST", a);
    }
    if !m.date.is_empty() {
        put("DATE", &m.date);
        put("YEAR", m.date.get(..4).unwrap_or(""));
    }
    put("COPYRIGHT", m.copyright.as_deref().unwrap_or(""));
    put("ISRC", &m.isrc);
    if !m.comment.is_empty() {
        put("COMMENT", &m.comment);
    }
    if let Some(bpm) = m.bpm {
        put("BPM", &bpm.to_string());
    }
    if let Some(l) = m.lyrics.as_deref().filter(|l| !l.is_empty()) {
        put("LYRICS", l);
    }
    for (key, names) in normalize_credits(&m.credits) {
        for n in names {
            put(&key, &n);
        }
    }
    if let Some(cover) = &m.cover {
        vc.insert_picture(front_cover(cover), None)?;
    }
    vc.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

fn text_atom(ilst: &mut Ilst, fourcc: &[u8; 4], value: &str) {
    if !value.is_empty() {
        ilst.insert(Atom::new(AtomIdent::Fourcc(*fourcc), AtomData::UTF8(value.to_string())));
    }
}

fn write_m4a(path: &Path, m: &TrackMeta) -> Result<()> {
    let mut ilst = Ilst::new();
    text_atom(&mut ilst, b"\xa9nam", &m.title);
    text_atom(&mut ilst, b"\xa9alb", &m.album_title);
    text_atom(&mut ilst, b"aART", &m.album_artist);
    text_atom(&mut ilst, b"\xa9ART", &m.artists.join("; "));
    text_atom(&mut ilst, b"\xa9day", &m.date);
    text_atom(&mut ilst, b"cprt", m.copyright.as_deref().unwrap_or(""));
    text_atom(&mut ilst, b"\xa9cmt", &m.comment);
    if let Some(l) = m.lyrics.as_deref() {
        text_atom(&mut ilst, b"\xa9lyr", l);
    }
    if m.track_number > 0 {
        ilst.set_track(m.track_number);
    }
    if m.disc_number > 0 {
        ilst.set_disk(m.disc_number);
    }
    if let Some(bpm) = m.bpm {
        ilst.insert(Atom::new(
            AtomIdent::Fourcc(*b"tmpo"),
            AtomData::Unknown { code: DataType::BeSignedInteger, data: (bpm.min(u16::MAX as u32) as u16).to_be_bytes().to_vec() },
        ));
    }
    if let Some(cover) = &m.cover {
        ilst.insert_picture(front_cover(cover));
    }
    ilst.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

pub fn write_video_tags(path: &Path, video: &Video) -> Result<()> {
    let mut ilst = Ilst::new();
    text_atom(&mut ilst, b"\xa9nam", &video.title);
    let artists: Vec<String> = video.artists.iter().map(|a| a.name.trim().to_string()).collect();
    text_atom(&mut ilst, b"\xa9ART", &artists.join("; "));
    if let Some(a) = &video.artist {
        text_atom(&mut ilst, b"aART", &a.name);
    }
    if let Some(t) = video.album.as_ref().and_then(|a| a.title.as_deref()) {
        text_atom(&mut ilst, b"\xa9alb", t);
    }
    if let Some(d) = video.stream_start_date.as_deref() {
        text_atom(&mut ilst, b"\xa9day", d.get(..10).unwrap_or(d));
    }
    if video.track_number > 0 {
        ilst.set_track(video.track_number);
    }
    if video.volume_number > 0 {
        ilst.set_disk(video.volume_number);
    }
    ilst.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::models::Contributor;

    #[test]
    fn credits_are_sorted_and_cleaned() {
        let entries = vec![CreditsEntry {
            kind: "Producer=É".into(),
            contributors: vec![Contributor { name: "Zoe Adams".into(), id: None }, Contributor { name: "Al Brown".into(), id: None }],
        }];
        let n = normalize_credits(&entries);
        assert_eq!(n[0].0, "PRODUCERE");
        assert_eq!(n[0].1, vec!["Zoe Adams", "Al Brown"]);
    }

    fn probe_tags(path: &Path) -> serde_json::Value {
        let out = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path)
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn lower_keys(v: &serde_json::Value) -> std::collections::HashMap<String, String> {
        v.as_object().map(|o| o.iter().map(|(k, v)| (k.to_lowercase(), v.as_str().unwrap_or("").to_string())).collect()).unwrap_or_default()
    }

    fn sample_meta() -> TrackMeta {
        TrackMeta {
            title: "Song (Live)".into(),
            track_number: 3,
            disc_number: 1,
            copyright: Some("(C) 2019 Label".into()),
            album_artist: "Main".into(),
            artists: vec!["Guest".into(), "Main".into()],
            album_title: "Record".into(),
            date: "2019-05-01".into(),
            isrc: "USABC1900001".into(),
            bpm: Some(120),
            lyrics: Some("la la".into()),
            credits: vec![CreditsEntry { kind: "Producer".into(), contributors: vec![Contributor { name: "Al Brown".into(), id: None }] }],
            // 1x1 PNG
            cover: Some(vec![
                0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0,
                0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D,
                0xB4, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
            ]),
            comment: String::new(),
        }
    }

    fn make(path: &Path, codec: &str) -> bool {
        std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=duration=1", "-c:a", codec])
            .arg(path)
            .status()
            .is_ok_and(|s| s.success())
    }

    #[test]
    fn real_files_get_tags() {
        if std::process::Command::new("ffprobe").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found, skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let flac = dir.path().join("a.flac");
        assert!(make(&flac, "flac"));
        write_track_tags(&flac, &sample_meta()).unwrap();
        let p = probe_tags(&flac);
        let t = lower_keys(&p["format"]["tags"]);
        assert_eq!(t["title"], "Song (Live)");
        assert_eq!(t["album"], "Record");
        assert_eq!(t["album_artist"], "Main");
        assert_eq!(t["date"], "2019-05-01");
        assert_eq!(t["isrc"], "USABC1900001");
        assert_eq!(t["track"], "3");
        assert_eq!(t["producer"], "Al Brown");
        assert!(t["artist"].contains("Guest"));
        let has_cover = p["streams"].as_array().unwrap().iter().any(|s| s["codec_type"] == "video");
        assert!(has_cover, "FLAC cover missing: {p}");

        let m4a = dir.path().join("b.m4a");
        assert!(make(&m4a, "aac"));
        write_track_tags(&m4a, &sample_meta()).unwrap();
        let p = probe_tags(&m4a);
        let t = lower_keys(&p["format"]["tags"]);
        assert_eq!(t["title"], "Song (Live)");
        assert_eq!(t["album_artist"], "Main");
        assert_eq!(t["artist"], "Guest; Main");
        assert_eq!(t["track"], "3");
        assert!(t["date"].starts_with("2019"));
        let has_cover = p["streams"].as_array().unwrap().iter().any(|s| s["codec_type"] == "video");
        assert!(has_cover, "M4A cover missing: {p}");
    }
}
