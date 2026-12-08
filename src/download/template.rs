//! Path templates, ported from tiddl's `format_template`. Supports Python
//! `str.format` style fields such as `{album.date:%Y}`, `{item.number:02d}`,
//! `{item.explicit:long; upper}` and `{album.master:[MAX] }`.

use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;

use crate::tidal::models::{Album, Media, Playlist};

#[derive(Debug, Clone)]
pub enum Val {
    Str(String),
    Int(i64),
    Date(NaiveDateTime),
    /// tiddl's `Explicit`: E / explicit / clean, with `upper`.
    Explicit(Option<bool>),
    /// tiddl's `UserFormat`: prints the format spec itself when true.
    Flag(bool),
}

/// A template namespace (`item`, `album`, `playlist`) or a bare value (`now`, `type`).
#[derive(Debug, Clone)]
pub enum Entry {
    Obj(HashMap<&'static str, Val>),
    Value(Val),
    /// Object that is not available for this download (e.g. `playlist` for an album).
    Missing,
}

#[derive(Debug, Default, Clone)]
pub struct Context {
    pub entries: HashMap<String, Entry>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct TemplateError(pub String);

/// Parse a Tidal date such as `2019-05-24`, `2019-05-24T00:00:00.000+0000`.
pub fn parse_date(s: &str) -> Option<NaiveDateTime> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.naive_utc());
    }
    if let Ok(dt) = chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z") {
        return Some(dt.naive_utc());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(dt);
    }
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0))
}

fn min_date() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(1, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap()
}

impl Context {
    pub fn new() -> Self {
        let mut c = Self::default();
        c.entries.insert("now".into(), Entry::Value(Val::Date(chrono::Local::now().naive_local())));
        c.entries.insert("item".into(), Entry::Missing);
        c.entries.insert("playlist".into(), Entry::Missing);
        c.entries.insert("album".into(), Entry::Obj(album_fields(None, "")));
        c
    }

    pub fn with_item(mut self, item: &Media, quality: &str) -> Self {
        self.entries.insert("item".into(), Entry::Obj(item_fields(item, quality)));
        self
    }

    pub fn with_album(mut self, album: Option<&Album>, quality: &str) -> Self {
        self.entries.insert("album".into(), Entry::Obj(album_fields(album, quality)));
        self
    }

    pub fn with_playlist(mut self, playlist: &Playlist, index: u32) -> Self {
        let mut m = HashMap::new();
        m.insert("uuid", Val::Str(playlist.uuid.clone()));
        m.insert("title", Val::Str(playlist.title.clone()));
        m.insert("index", Val::Int(index as i64));
        let created = playlist.created.as_deref().and_then(parse_date).unwrap_or_else(min_date);
        let updated = playlist.last_updated.as_deref().and_then(parse_date).unwrap_or_else(min_date);
        m.insert("created", Val::Date(created));
        m.insert("updated", Val::Date(updated));
        self.entries.insert("playlist".into(), Entry::Obj(m));
        self
    }

    pub fn with_value(mut self, key: &str, v: Val) -> Self {
        self.entries.insert(key.to_string(), Entry::Value(v));
        self
    }
}

fn sorted_names<'a>(it: impl Iterator<Item = &'a crate::tidal::models::ArtistRef>) -> Vec<String> {
    let mut v: Vec<String> = it.map(|a| a.name.clone()).collect();
    v.sort();
    v
}

fn item_fields(item: &Media, quality: &str) -> HashMap<&'static str, Val> {
    let (id, title, number, volume, artists, artist, explicit) = match item {
        Media::Track(t) => (t.id, &t.title, t.track_number, t.volume_number, &t.artists, &t.artist, t.explicit),
        Media::Video(v) => (v.id, &v.title, v.track_number, v.volume_number, &v.artists, &v.artist, v.explicit),
    };
    let main = sorted_names(artists.iter().filter(|a| a.kind.as_deref() == Some("MAIN")));
    let feat = sorted_names(artists.iter().filter(|a| a.is_featured()));
    let (version, copyright, bpm, isrc, dolby) = match item {
        Media::Track(t) => (
            t.version.clone().unwrap_or_default(),
            t.copyright.clone().unwrap_or_default(),
            t.bpm.unwrap_or(0) as i64,
            t.isrc.clone().unwrap_or_default(),
            t.media_metadata.tags.iter().any(|x| x == "DOLBY_ATMOS"),
        ),
        Media::Video(_) => (String::new(), String::new(), 0, String::new(), false),
    };
    let title_version = if version.is_empty() { title.clone() } else { format!("{title} ({version})") };
    let mut all = main.clone();
    all.extend(feat.iter().cloned());
    let mut m = HashMap::new();
    m.insert("id", Val::Int(id as i64));
    m.insert("title", Val::Str(title.clone()));
    m.insert("title_version", Val::Str(title_version));
    m.insert("number", Val::Int(number as i64));
    m.insert("volume", Val::Int(volume as i64));
    m.insert("version", Val::Str(version));
    m.insert("copyright", Val::Str(copyright));
    m.insert("bpm", Val::Int(bpm));
    m.insert("isrc", Val::Str(isrc));
    m.insert("quality", Val::Str(quality.to_string()));
    let artist = crate::tidal::models::main_artist(artist, artists);
    m.insert("artist", Val::Str(artist.map(|a| a.name.clone()).unwrap_or_default()));
    m.insert("artists", Val::Str(main.join("; ")));
    m.insert("features", Val::Str(feat.join("; ")));
    m.insert("artists_with_features", Val::Str(all.join("; ")));
    m.insert("explicit", Val::Explicit(explicit));
    m.insert("dolby", Val::Flag(dolby));
    m
}

fn album_fields(album: Option<&Album>, quality: &str) -> HashMap<&'static str, Val> {
    let mut m = HashMap::new();
    match album {
        None => {
            m.insert("id", Val::Int(0));
            m.insert("title", Val::Str(String::new()));
            m.insert("artist", Val::Str(String::new()));
            m.insert("artists", Val::Str(String::new()));
            m.insert("date", Val::Date(min_date()));
            m.insert("explicit", Val::Explicit(None));
            m.insert("master", Val::Flag(false));
            m.insert("release", Val::Str(String::new()));
        }
        Some(a) => {
            m.insert("id", Val::Int(a.id as i64));
            m.insert("title", Val::Str(a.title.clone()));
            m.insert("artist", Val::Str(a.artist.as_ref().map(|x| x.name.clone()).unwrap_or_default()));
            let main: Vec<String> = a.artists.iter().filter(|x| x.kind.as_deref() == Some("MAIN")).map(|x| x.name.clone()).collect();
            m.insert("artists", Val::Str(main.join(", ")));
            m.insert("date", Val::Date(a.release_date.as_deref().and_then(parse_date).unwrap_or_else(min_date)));
            m.insert("explicit", Val::Explicit(a.explicit));
            let master = a.media_metadata.tags.iter().any(|t| t == "HIRES_LOSSLESS") && quality == "MAX";
            m.insert("master", Val::Flag(master));
            m.insert("release", Val::Str(a.kind.clone().unwrap_or_default()));
        }
    }
    m
}

/// Format one template string (no path splitting).
pub fn format_str(template: &str, ctx: &Context) -> Result<String, TemplateError> {
    let mut out = String::new();
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            if chars.get(i + 1) == Some(&'{') {
                out.push('{');
                i += 2;
                continue;
            }
            let end = chars[i + 1..]
                .iter()
                .position(|&x| x == '}')
                .map(|p| p + i + 1)
                .ok_or_else(|| TemplateError(format!("Unclosed '{{' in template: {template}")))?;
            let field: String = chars[i + 1..end].iter().collect();
            out.push_str(&format_field(&field, ctx)?);
            i = end + 1;
        } else if c == '}' {
            if chars.get(i + 1) == Some(&'}') {
                i += 2;
            } else {
                i += 1;
            }
            out.push('}');
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

fn format_field(field: &str, ctx: &Context) -> Result<String, TemplateError> {
    let (name, spec) = match field.find(':') {
        Some(p) => (&field[..p], &field[p + 1..]),
        None => (field, ""),
    };
    let mut parts = name.splitn(2, '.');
    let mut root = parts.next().unwrap_or("").trim();
    let mut attr = parts.next();
    let mut spec = spec;
    // `{album}` alone is an object in current tiddl, but the album title in older versions.
    if attr.is_none() && !matches!(ctx.entries.get(root), Some(Entry::Value(_))) {
        if let Some((r, a, default_spec)) = legacy_alias(root) {
            root = r;
            attr = Some(a);
            if spec.is_empty() {
                spec = default_spec;
            }
        }
    }
    let entry = ctx.entries.get(root).ok_or_else(|| TemplateError(format!("Unknown template field '{root}'")))?;
    let val = match (entry, attr) {
        (Entry::Value(v), None) => v,
        (Entry::Obj(m), Some(a)) => m.get(a).ok_or_else(|| TemplateError(format!("'{root}' has no attribute '{a}'")))?,
        (Entry::Missing, Some(a)) => return Err(TemplateError(format!("'{root}.{a}' is not available for this download"))),
        (Entry::Missing, None) | (Entry::Obj(_), None) => {
            return Err(TemplateError(format!("'{root}' needs an attribute, like {root}.title")))
        }
        (Entry::Value(_), Some(a)) => return Err(TemplateError(format!("'{root}' has no attribute '{a}'"))),
    };
    format_val(val, spec)
}

/// Short names from older tiddl versions (`{artist}/{title}`), mapped to the
/// current fields. `{title}` includes the version, e.g. "Song (Live)", so two
/// versions of a song don't end up as the same file.
fn legacy_alias(name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match name {
        "id" => ("item", "id", ""),
        "title" => ("item", "title_version", ""),
        "version" => ("item", "version", ""),
        "artist" => ("item", "artist", ""),
        "artists" => ("item", "artists", ""),
        "features" => ("item", "features", ""),
        "artists_with_features" => ("item", "artists_with_features", ""),
        "number" => ("item", "number", ""),
        "disc" => ("item", "volume", ""),
        "bpm" => ("item", "bpm", ""),
        "isrc" => ("item", "isrc", ""),
        "quality" => ("item", "quality", ""),
        "explicit" => ("item", "explicit", ""),
        "album" => ("album", "title", ""),
        "album_id" => ("album", "id", ""),
        "album_artist" => ("album", "artist", ""),
        "date" | "released" => ("album", "date", "%Y-%m-%d"),
        "year" => ("album", "date", "%Y"),
        "playlist" => ("playlist", "title", ""),
        "playlist_number" => ("playlist", "index", ""),
        _ => return None,
    })
}

fn format_val(val: &Val, spec: &str) -> Result<String, TemplateError> {
    Ok(match val {
        Val::Str(s) => apply_width(s, spec, false),
        Val::Int(n) => format_int(*n, spec),
        Val::Date(d) => {
            if spec.is_empty() {
                d.format("%Y-%m-%d %H:%M:%S").to_string()
            } else {
                strftime(d, spec)?
            }
        }
        Val::Explicit(v) => match v {
            None => String::new(),
            Some(e) => {
                let features: Vec<&str> = spec.split("; ").collect();
                let base = if features.contains(&"long") {
                    if *e {
                        "explicit"
                    } else {
                        ""
                    }
                } else if features.contains(&"full") {
                    if *e {
                        "explicit"
                    } else {
                        "clean"
                    }
                } else if *e {
                    "E"
                } else {
                    ""
                };
                if features.contains(&"upper") {
                    base.to_uppercase()
                } else {
                    base.to_string()
                }
            }
        },
        Val::Flag(b) => {
            if *b {
                spec.to_string()
            } else {
                String::new()
            }
        }
    })
}

fn strftime(d: &NaiveDateTime, spec: &str) -> Result<String, TemplateError> {
    use chrono::format::{Item, StrftimeItems};
    let items: Vec<Item> = StrftimeItems::new(spec).collect();
    if items.iter().any(|i| matches!(i, Item::Error)) {
        return Err(TemplateError(format!("Invalid date format '{spec}'")));
    }
    Ok(d.format_with_items(items.into_iter()).to_string())
}

struct Spec {
    fill: char,
    align: Option<char>,
    zero: bool,
    width: usize,
}

fn parse_spec(spec: &str) -> Spec {
    let chars: Vec<char> = spec.chars().collect();
    let mut i = 0;
    let mut fill = ' ';
    let mut align = None;
    if chars.len() >= 2 && matches!(chars[1], '<' | '>' | '^' | '=') {
        fill = chars[0];
        align = Some(chars[1]);
        i = 2;
    } else if !chars.is_empty() && matches!(chars[0], '<' | '>' | '^' | '=') {
        align = Some(chars[0]);
        i = 1;
    }
    if i < chars.len() && matches!(chars[i], '+' | '-' | ' ') {
        i += 1;
    }
    let mut zero = false;
    if i < chars.len() && chars[i] == '0' {
        zero = true;
        i += 1;
    }
    let mut width = 0usize;
    while i < chars.len() && chars[i].is_ascii_digit() {
        width = width * 10 + chars[i].to_digit(10).unwrap() as usize;
        i += 1;
    }
    Spec { fill, align, zero, width }
}

fn pad(s: &str, sp: &Spec, numeric: bool) -> String {
    let len = s.chars().count();
    if len >= sp.width {
        return s.to_string();
    }
    let n = sp.width - len;
    if sp.zero && sp.align.is_none() && numeric {
        let (sign, digits) = if let Some(rest) = s.strip_prefix('-') { ("-", rest) } else { ("", s) };
        return format!("{sign}{}{digits}", "0".repeat(n));
    }
    let fill = if sp.zero && sp.align.is_none() { '0' } else { sp.fill };
    let align = sp.align.unwrap_or(if numeric { '>' } else { '<' });
    let f = |k: usize| fill.to_string().repeat(k);
    match align {
        '>' | '=' => format!("{}{s}", f(n)),
        '^' => format!("{}{s}{}", f(n / 2), f(n - n / 2)),
        _ => format!("{s}{}", f(n)),
    }
}

fn format_int(n: i64, spec: &str) -> String {
    pad(&n.to_string(), &parse_spec(spec), true)
}

fn apply_width(s: &str, spec: &str, numeric: bool) -> String {
    if spec.is_empty() {
        return s.to_string();
    }
    let sp = parse_spec(spec);
    // precision (`.N`) truncates strings
    let s = match spec.find('.') {
        Some(p) => {
            let digits: String = spec[p + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
            match digits.parse::<usize>() {
                Ok(max) => s.chars().take(max).collect(),
                Err(_) => s.to_string(),
            }
        }
        None => s.to_string(),
    };
    pad(&s, &sp, numeric)
}

/// tiddl's `_clean_segment`: make one path segment safe on Windows and NAS shares.
pub fn clean_segment(text: &str) -> String {
    let forbidden = Regex::new(r#"[\\/:"*?<>|]+"#).unwrap();
    let dots = Regex::new(r"\.{2,}").unwrap();
    let spaces = Regex::new(r"\s{2,}").unwrap();
    let t = forbidden.replace_all(text, "");
    let t = dots.replace_all(&t, ".");
    let t = t.trim_end_matches([' ', '.']);
    let t = spaces.replace_all(t, " ");
    let t = t.trim();
    if t.is_empty() {
        "_".into()
    } else {
        t.to_string()
    }
}

/// Format a full path template: each `/`-separated segment is formatted then cleaned.
pub fn format_path(template: &str, ctx: &Context) -> Result<String, TemplateError> {
    let segments: Result<Vec<String>, TemplateError> =
        template.split('/').map(|seg| format_str(seg, ctx).map(|s| clean_segment(&s))).collect();
    Ok(segments?.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::models::*;

    fn sample() -> (Media, Album) {
        let track = Track {
            id: 77,
            title: "Song".into(),
            version: Some("Live".into()),
            track_number: 3,
            volume_number: 1,
            explicit: Some(true),
            artist: Some(ArtistRef { id: 1, name: "Main".into(), kind: Some("MAIN".into()), picture: None }),
            artists: vec![
                ArtistRef { id: 2, name: "Zed".into(), kind: Some("MAIN".into()), picture: None },
                ArtistRef { id: 1, name: "Main".into(), kind: Some("MAIN".into()), picture: None },
                ArtistRef { id: 3, name: "Guest".into(), kind: Some("FEATURED".into()), picture: None },
            ],
            ..Default::default()
        };
        let album = Album {
            id: 9,
            title: "Record: Part 1?".into(),
            release_date: Some("2019-05-24".into()),
            artist: Some(ArtistRef { id: 1, name: "Main".into(), kind: Some("MAIN".into()), picture: None }),
            media_metadata: MediaMetadata { tags: vec!["HIRES_LOSSLESS".into()] },
            ..Default::default()
        };
        (Media::Track(Box::new(track)), album)
    }

    #[test]
    fn tidarr_default_template() {
        let (item, album) = sample();
        let ctx = Context::new().with_item(&item, "MAX").with_album(Some(&album), "MAX");
        let p = format_path("{album.artist}/{album.date:%Y} - {album.title}/{item.number:02d}. {item.title_version}", &ctx).unwrap();
        assert_eq!(p, "Main/2019 - Record Part 1/03. Song (Live)");
    }

    #[test]
    fn artists_and_flags() {
        let (item, album) = sample();
        let ctx = Context::new().with_item(&item, "MAX").with_album(Some(&album), "MAX");
        assert_eq!(format_str("{item.artists}", &ctx).unwrap(), "Main; Zed");
        assert_eq!(format_str("{item.artists_with_features}", &ctx).unwrap(), "Main; Zed; Guest");
        assert_eq!(format_str("{item.explicit}", &ctx).unwrap(), "E");
        assert_eq!(format_str("{item.explicit:long; upper}", &ctx).unwrap(), "EXPLICIT");
        assert_eq!(format_str("{album.master:[MAX] }x", &ctx).unwrap(), "[MAX] x");
        assert_eq!(format_str("{item.number:>3}", &ctx).unwrap(), "  3");
        assert_eq!(format_str("{{literal}}", &ctx).unwrap(), "{literal}");
    }

    #[test]
    fn search_results_still_get_an_artist_folder() {
        // Tidal's search leaves out `artist`: songs found that way must not land in "_".
        let track = Track {
            title: "Misery Business".into(),
            artists: vec![
                ArtistRef { id: 3, name: "Guest".into(), kind: Some("FEATURED".into()), picture: None },
                ArtistRef { id: 1, name: "Paramore".into(), kind: Some("MAIN".into()), picture: None },
            ],
            ..Default::default()
        };
        let item = Media::Track(Box::new(track));
        let ctx = Context::new().with_item(&item, "MAX");
        assert_eq!(format_path("{item.artist}/{item.title_version}", &ctx).unwrap(), "Paramore/Misery Business");
    }

    #[test]
    fn missing_playlist_is_an_error() {
        let (item, _) = sample();
        let ctx = Context::new().with_item(&item, "HIGH");
        assert!(format_path("{playlist.title}/{item.title}", &ctx).is_err());
        assert!(format_path("{nope}", &ctx).is_err());
    }

    #[test]
    fn old_tiddl_short_names() {
        let (item, album) = sample();
        let ctx = Context::new().with_item(&item, "MAX").with_album(Some(&album), "MAX");
        assert_eq!(format_path("{artist}/{title}", &ctx).unwrap(), "Main/Song (Live)");
        assert_eq!(
            format_path("{album_artist}/{year} - {album}/{number:02d}. {title}", &ctx).unwrap(),
            "Main/2019 - Record Part 1/03. Song (Live)"
        );
        assert_eq!(format_str("{date}", &ctx).unwrap(), "2019-05-24");
        // A real field of the same name still wins, and unknown names still fail.
        assert_eq!(format_str("{now:%Y}", &ctx).unwrap().len(), 4);
        assert!(format_path("{nope}", &ctx).is_err());
    }

    #[test]
    fn segments_are_cleaned() {
        assert_eq!(clean_segment("  a..b ..  "), "a.b");
        assert_eq!(clean_segment("x   y"), "x y");
        assert_eq!(clean_segment("???"), "_");
    }

    #[test]
    fn playlist_fields() {
        let (item, _) = sample();
        let pl = Playlist {
            uuid: "u".into(),
            title: "Road trip".into(),
            created: Some("2024-01-02T03:04:05.000+0000".into()),
            ..Default::default()
        };
        let ctx = Context::new().with_item(&item, "HIGH").with_playlist(&pl, 7);
        assert_eq!(format_path("{playlist.title}/{playlist.index:03d} {playlist.created:%Y}", &ctx).unwrap(), "Road trip/007 2024");
    }
}
