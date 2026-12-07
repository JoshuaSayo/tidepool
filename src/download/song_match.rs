//! Finding songs on Tidal: the track a music video is made for, so a
//! playlist's videos can be saved as audio (`videos_filter = "audio"`), and
//! another release of a track Tidal no longer streams.

use crate::tidal::models::{Track, Video};

/// Bracketed words that describe the video rather than the song, as in
/// "Song (Official Music Video)" or "Song [M/V]".
const VIDEO_WORDS: [&str; 14] = [
    "video",
    "m/v",
    "mv",
    "visualizer",
    "visualiser",
    "performance",
    "dance practice",
    "choreography",
    "lyric",
    "official",
    "teaser",
    "clip",
    "4k",
    "hd",
];

/// Versions of a song that aren't the song itself, unless the video says so.
const OTHER_VERSIONS: [&str; 12] =
    ["instrumental", "inst", "acapella", "a cappella", "karaoke", "sped up", "slowed", "reverb", "remix", "edit", "8d", "nightcore"];

/// Lower case, letters and digits only (any script), single spaces.
pub fn normalize(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { ' ' }).collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn describes_video(group: &str) -> bool {
    let g = normalize(group);
    let words: Vec<&str> = g.split(' ').collect();
    VIDEO_WORDS.iter().any(|w| {
        let w = normalize(w);
        if w.contains(' ') {
            g.contains(&w)
        } else {
            words.contains(&w.as_str()) || (w == "mv" && g.contains("m v"))
        }
    })
}

/// The song's title from a video title: drops "(Official Video)", "[MV]" and
/// a trailing " - Official Music Video".
pub fn song_title(video_title: &str) -> String {
    let mut out = String::new();
    let mut rest = video_title;
    while let Some(start) = rest.find(['(', '[']) {
        let close = if rest[start..].starts_with('(') { ')' } else { ']' };
        let Some(len) = rest[start..].find(close) else { break };
        let group = &rest[start + 1..start + len];
        out.push_str(&rest[..start]);
        if !describes_video(group) {
            out.push_str(&rest[start..=start + len]);
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    let mut title = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(i) = title.rfind(" - ") {
        if describes_video(&title[i + 3..]) {
            title.truncate(i);
        }
    }
    title.trim().to_string()
}

/// The title without anything in brackets or after " - ".
pub fn base_title(s: &str) -> String {
    let end = s.find(['(', '[']).unwrap_or(s.len());
    let s = &s[..end];
    let s = s.split(" - ").next().unwrap_or(s);
    normalize(s)
}

pub fn full_title(t: &Track) -> String {
    match t.version.as_deref() {
        Some(v) if !v.is_empty() && !t.title.contains(v) => format!("{} ({v})", t.title),
        _ => t.title.clone(),
    }
}

pub fn is_other_version(title: &str) -> bool {
    let n = normalize(title);
    let words: Vec<&str> = n.split(' ').collect();
    OTHER_VERSIONS.iter().any(|w| if w.contains(' ') { n.contains(w) } else { words.contains(w) })
}

pub fn quality_rank(t: &Track) -> u8 {
    if t.media_metadata.tags.iter().any(|x| x == "HIRES_LOSSLESS") {
        3
    } else {
        match t.audio_quality.as_str() {
            "HI_RES_LOSSLESS" | "HI_RES" => 3,
            "LOSSLESS" => 2,
            "HIGH" => 1,
            _ => 0,
        }
    }
}

/// The track that is this video's song, if one of `tracks` is: same artist,
/// same title, the plain song rather than an instrumental or remix.
pub fn best_match<'a>(video: &Video, tracks: &'a [Track]) -> Option<&'a Track> {
    let song = song_title(&video.title);
    let song_n = normalize(&song);
    let song_base = base_title(&song);
    let video_is_other = is_other_version(&song);
    let video_artists: Vec<u64> = video.artist.iter().chain(video.artists.iter()).map(|a| a.id).filter(|id| *id != 0).collect();
    let video_names: Vec<String> = video.artist.iter().chain(video.artists.iter()).map(|a| normalize(&a.name)).collect();

    tracks
        .iter()
        .filter(|t| t.allow_streaming)
        .filter(|t| {
            t.artist.iter().chain(t.artists.iter()).any(|a| video_artists.contains(&a.id) || video_names.contains(&normalize(&a.name)))
        })
        .filter_map(|t| {
            let full = full_title(t);
            if !video_is_other && is_other_version(&full) {
                return None;
            }
            // "Seven (feat. Latto)" matches "Seven (feat. Latto)" with version "Explicit Ver.".
            let mut score: i32 = if normalize(&full) == song_n || normalize(&t.title) == song_n {
                3
            } else if base_title(&full) == song_base && !song_base.is_empty() {
                1
            } else {
                return None;
            };
            if video.explicit.is_some() && video.explicit == t.explicit {
                score += 1;
            }
            Some((score, t))
        })
        .max_by(|(sa, a), (sb, b)| {
            sa.cmp(sb)
                .then(quality_rank(a).cmp(&quality_rank(b)))
                // Closest length wins (videos often run a little longer).
                .then(b.duration.abs_diff(video.duration).cmp(&a.duration.abs_diff(video.duration)))
        })
        .map(|(_, t)| t)
}

/// Another release of `orig` that Tidal streams: the same recording (ISRC),
/// else the same artist and title at the same length.
pub fn same_song<'a>(orig: &Track, tracks: &'a [Track]) -> Option<&'a Track> {
    let isrc = orig.isrc.as_deref().map(str::trim).filter(|i| !i.is_empty());
    let ids: Vec<u64> = orig.artist.iter().chain(orig.artists.iter()).map(|a| a.id).filter(|id| *id != 0).collect();
    let names: Vec<String> = orig.artist.iter().chain(orig.artists.iter()).map(|a| normalize(&a.name)).collect();
    let full = normalize(&full_title(orig));
    let base = base_title(&full_title(orig));
    let orig_is_other = is_other_version(&full_title(orig));
    let close = |t: &Track| orig.duration == 0 || t.duration.abs_diff(orig.duration) <= 5;

    tracks
        .iter()
        .filter(|t| t.allow_streaming && t.id != orig.id)
        .filter_map(|t| {
            if isrc.is_some() && t.isrc.as_deref().map(str::trim) == isrc {
                return Some((3, t));
            }
            let same_artist = t.artist.iter().chain(t.artists.iter()).any(|a| ids.contains(&a.id) || names.contains(&normalize(&a.name)));
            if !same_artist || !close(t) || (!orig_is_other && is_other_version(&full_title(t))) {
                return None;
            }
            if normalize(&full_title(t)) == full {
                Some((2, t))
            } else if !base.is_empty() && base_title(&full_title(t)) == base {
                Some((1, t))
            } else {
                None
            }
        })
        .max_by(|(sa, a), (sb, b)| {
            sa.cmp(sb)
                .then((a.explicit == orig.explicit).cmp(&(b.explicit == orig.explicit)))
                .then(quality_rank(a).cmp(&quality_rank(b)))
                .then(b.duration.abs_diff(orig.duration).cmp(&a.duration.abs_diff(orig.duration)))
        })
        .map(|(_, t)| t)
}

/// What to search Tidal for to find another release of a track.
pub fn track_query(t: &Track) -> String {
    let artist = t.artist.as_ref().or(t.artists.first()).map(|a| a.name.as_str()).unwrap_or("");
    format!("{artist} {}", base_or_song(&t.title)).trim().to_string()
}

/// What to search Tidal for: main artist and song title.
pub fn search_query(video: &Video) -> String {
    let artist = video.artist.as_ref().or(video.artists.first()).map(|a| a.name.as_str()).unwrap_or("");
    format!("{artist} {}", base_or_song(&song_title(&video.title))).trim().to_string()
}

/// Search with the title before "(feat. ...)": Tidal finds songs more reliably that way.
fn base_or_song(song: &str) -> String {
    let end = song.find(['(', '[']).unwrap_or(song.len());
    let base = song[..end].trim();
    if base.is_empty() {
        song.to_string()
    } else {
        base.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::models::ArtistRef;

    fn artist(id: u64, name: &str) -> ArtistRef {
        ArtistRef { id, name: name.into(), kind: Some("MAIN".into()), picture: None }
    }

    fn video(title: &str, artist_id: u64, duration: u64) -> Video {
        Video {
            title: title.into(),
            duration,
            artist: Some(artist(artist_id, "Jung Kook")),
            artists: vec![artist(artist_id, "Jung Kook")],
            explicit: Some(true),
            ..Default::default()
        }
    }

    fn track(id: u64, title: &str, version: Option<&str>, artist_id: u64, duration: u64, explicit: bool) -> Track {
        let name = if artist_id == 7 { "Jung Kook" } else { "Someone Else" };
        Track {
            id,
            title: title.into(),
            version: version.map(Into::into),
            duration,
            explicit: Some(explicit),
            audio_quality: "LOSSLESS".into(),
            allow_streaming: true,
            artist: Some(artist(artist_id, name)),
            artists: vec![artist(artist_id, name)],
            ..Default::default()
        }
    }

    #[test]
    fn video_words_are_dropped() {
        assert_eq!(song_title("Seven (feat. Latto) (Official MV)"), "Seven (feat. Latto)");
        assert_eq!(song_title("HOWLING [M/V]"), "HOWLING");
        assert_eq!(song_title("Cupid - Official Music Video"), "Cupid");
        assert_eq!(song_title("Boom Boom Bass (Performance Video)"), "Boom Boom Bass");
        assert_eq!(song_title("내 사랑 (MY LOVE)"), "내 사랑 (MY LOVE)");
        assert_eq!(song_title("Love wins all"), "Love wins all");
    }

    #[test]
    fn picks_the_plain_song() {
        let v = video("Seven (feat. Latto) (Official MV)", 7, 230);
        let tracks = vec![
            track(1, "Seven", Some("Instrumental"), 7, 184, false),
            track(2, "Seven (feat. Latto)", Some("Clean Ver."), 7, 184, false),
            track(3, "Seven (feat. Latto)", Some("Explicit Ver."), 7, 184, true),
            track(4, "Seven (feat. Latto)", None, 99, 184, true), // another artist
        ];
        // Exact titles beat "Seven (Instrumental)"; explicit like the video wins the tie.
        assert_eq!(best_match(&v, &tracks).map(|t| t.id), Some(3));
    }

    #[test]
    fn exact_title_wins_and_versions_are_avoided() {
        let v = video("3D", 7, 200);
        let tracks = vec![track(1, "3D", Some("Instrumental"), 7, 200, true), track(2, "3D (feat. Jack Harlow)", None, 7, 200, true)];
        assert_eq!(best_match(&v, &tracks).map(|t| t.id), Some(2));
        let only_inst = vec![track(1, "3D", Some("Instrumental"), 7, 200, true)];
        assert!(best_match(&v, &only_inst).is_none());
    }

    #[test]
    fn unavailable_track_finds_its_reissue() {
        let mut old = track(580483, "Misery Business", None, 7, 211, false);
        old.allow_streaming = false;
        old.isrc = Some("USAT20702437".into());
        let mut reissue = track(77_000_001, "Misery Business", None, 7, 212, false);
        reissue.isrc = Some("USAT20702437".into());
        let live = track(77_000_002, "Misery Business", Some("Live"), 7, 260, false);
        let inst = track(77_000_003, "Misery Business", Some("Instrumental"), 7, 211, false);
        let other_artist = track(77_000_004, "Misery Business", None, 99, 211, false);
        let mut locked = reissue.clone();
        locked.id = 77_000_005;
        locked.allow_streaming = false;
        let found = |list: Vec<Track>| same_song(&old, &list).map(|t| t.id);

        assert_eq!(found(vec![live.clone(), inst.clone(), reissue.clone(), other_artist.clone(), locked.clone()]), Some(77_000_001));
        // No ISRC match: same artist, title and length still count.
        let mut same_title = reissue.clone();
        same_title.isrc = Some("OTHER".into());
        assert_eq!(found(vec![live.clone(), same_title]), Some(77_000_001));
        // Never a live, instrumental or other artist's version, nor one Tidal doesn't stream either.
        assert_eq!(found(vec![live, inst, other_artist, locked, old.clone()]), None);
        assert_eq!(track_query(&old), "Jung Kook Misery Business");
    }

    #[test]
    fn unrelated_titles_dont_match() {
        let v = video("Standing Next to You (Dance Practice)", 7, 200);
        let tracks = vec![track(1, "Standing Next to Me", None, 7, 200, true)];
        assert!(best_match(&v, &tracks).is_none());
        assert_eq!(search_query(&v), "Jung Kook Standing Next to You");
    }
}
