//! Music videos as songs: find the Tidal track a music video is made for, so a
//! playlist's videos can be saved as audio (`videos_filter = "audio"`).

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
fn base_title(s: &str) -> String {
    let end = s.find(['(', '[']).unwrap_or(s.len());
    let s = &s[..end];
    let s = s.split(" - ").next().unwrap_or(s);
    normalize(s)
}

fn full_title(t: &Track) -> String {
    match t.version.as_deref() {
        Some(v) if !v.is_empty() && !t.title.contains(v) => format!("{} ({v})", t.title),
        _ => t.title.clone(),
    }
}

fn is_other_version(title: &str) -> bool {
    let n = normalize(title);
    let words: Vec<&str> = n.split(' ').collect();
    OTHER_VERSIONS.iter().any(|w| if w.contains(' ') { n.contains(w) } else { words.contains(w) })
}

fn quality_rank(t: &Track) -> u8 {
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
    fn unrelated_titles_dont_match() {
        let v = video("Standing Next to You (Dance Practice)", 7, 200);
        let tracks = vec![track(1, "Standing Next to Me", None, 7, 200, true)];
        assert!(best_match(&v, &tracks).is_none());
        assert_eq!(search_query(&v), "Jung Kook Standing Next to You");
    }
}
