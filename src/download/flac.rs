//! Native "FLAC in MP4" to plain `.flac`, replacing tiddl's `ffmpeg -c copy` step.
//!
//! Tidal serves lossless audio as FLAC frames inside an MP4 container (plain
//! or fragmented DASH). A FLAC file is just `fLaC` + metadata blocks + frames:
//! the metadata blocks are stored verbatim in the MP4 `dfLa` box, and the
//! frames are the `mdat` payloads, so no decoding is needed.

use std::io::{Read, Seek, SeekFrom, Write};

use anyhow::{anyhow, bail, Result};

/// What the container holds.
#[derive(Debug, PartialEq, Eq)]
pub enum Content {
    /// Already a FLAC file.
    Flac,
    /// MP4 with a FLAC track: converted.
    Mp4Flac,
    /// MP4 with another codec (AAC, Dolby): keep as `.m4a`.
    Mp4Other(String),
}

struct Box_<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

fn boxes(mut data: &[u8]) -> Result<Vec<Box_<'_>>> {
    let mut out = vec![];
    while data.len() >= 8 {
        let size32 = u32::from_be_bytes(data[0..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = data[4..8].try_into().unwrap();
        let (header, size) = match size32 {
            0 => (8u64, data.len() as u64),
            1 => {
                if data.len() < 16 {
                    bail!("truncated large box");
                }
                (16, u64::from_be_bytes(data[8..16].try_into().unwrap()))
            }
            n => (8, n),
        };
        if size < header || size > data.len() as u64 {
            bail!("invalid MP4 box size for {}", String::from_utf8_lossy(&kind));
        }
        out.push(Box_ { kind, body: &data[header as usize..size as usize] });
        data = &data[size as usize..];
    }
    Ok(out)
}

fn find<'a>(list: &'a [Box_<'a>], kind: &[u8; 4]) -> Option<&'a Box_<'a>> {
    list.iter().find(|b| &b.kind == kind)
}

/// Find the audio sample entry (`fLaC`, `mp4a`, ...) and return (fourcc, entry body).
fn sample_entry(moov: &[u8]) -> Result<([u8; 4], Vec<u8>)> {
    let moov_children = boxes(moov)?;
    for trak in moov_children.iter().filter(|b| &b.kind == b"trak") {
        let t = boxes(trak.body)?;
        let Some(mdia) = find(&t, b"mdia") else { continue };
        let m = boxes(mdia.body)?;
        let Some(minf) = find(&m, b"minf") else { continue };
        let mi = boxes(minf.body)?;
        let Some(stbl) = find(&mi, b"stbl") else { continue };
        let st = boxes(stbl.body)?;
        let Some(stsd) = find(&st, b"stsd") else { continue };
        // FullBox: version+flags (4) + entry_count (4), then entries
        if stsd.body.len() < 8 {
            continue;
        }
        let entries = boxes(&stsd.body[8..])?;
        if let Some(e) = entries.first() {
            return Ok((e.kind, e.body.to_vec()));
        }
    }
    Err(anyhow!("no audio track found in MP4"))
}

/// FLAC metadata blocks from an `fLaC` audio sample entry's `dfLa` child box.
fn dfla_blocks(entry: &[u8]) -> Result<Vec<u8>> {
    // SampleEntry (8) + AudioSampleEntry (20); QuickTime v1/v2 add 16/36 bytes.
    if entry.len() < 28 {
        bail!("short fLaC sample entry");
    }
    let version = u16::from_be_bytes([entry[8], entry[9]]);
    let skip = match version {
        1 => 28 + 16,
        2 => 28 + 36,
        _ => 28,
    };
    let children = boxes(entry.get(skip..).ok_or_else(|| anyhow!("short sample entry"))?)?;
    let dfla = find(&children, b"dfLa").ok_or_else(|| anyhow!("dfLa box not found"))?;
    // FullBox header (version + flags)
    let blocks = dfla.body.get(4..).ok_or_else(|| anyhow!("short dfLa box"))?;
    // Re-chain the blocks so only the final one carries the "last block" flag.
    let mut out = Vec::with_capacity(blocks.len());
    let mut pos = 0;
    let mut parsed = vec![];
    while pos + 4 <= blocks.len() {
        let kind = blocks[pos] & 0x7f;
        let len = u32::from_be_bytes([0, blocks[pos + 1], blocks[pos + 2], blocks[pos + 3]]) as usize;
        let end = pos + 4 + len;
        if end > blocks.len() {
            bail!("truncated FLAC metadata block");
        }
        parsed.push((kind, &blocks[pos + 4..end]));
        let last = blocks[pos] & 0x80 != 0;
        pos = end;
        if last {
            break;
        }
    }
    if parsed.first().map(|(k, _)| *k) != Some(0) {
        bail!("dfLa does not start with STREAMINFO");
    }
    let n = parsed.len();
    for (i, (kind, data)) in parsed.into_iter().enumerate() {
        let flag = if i + 1 == n { 0x80 } else { 0 };
        out.push(kind | flag);
        out.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(data);
    }
    Ok(out)
}

struct TopBox {
    kind: [u8; 4],
    start: u64,
    len: u64,
}

fn top_level<R: Read + Seek>(r: &mut R) -> Result<Vec<TopBox>> {
    let total = r.seek(SeekFrom::End(0))?;
    let mut pos = 0u64;
    let mut out = vec![];
    while pos + 8 <= total {
        r.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        r.read_exact(&mut h[..8])?;
        let size32 = u32::from_be_bytes(h[0..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = h[4..8].try_into().unwrap();
        let (header, size) = match size32 {
            0 => (8, total - pos),
            1 => {
                r.read_exact(&mut h[8..16])?;
                (16, u64::from_be_bytes(h[8..16].try_into().unwrap()))
            }
            n => (8, n),
        };
        if size < header || pos + size > total {
            bail!("invalid MP4 box size for {}", String::from_utf8_lossy(&kind));
        }
        out.push(TopBox { kind, start: pos + header, len: size - header });
        pos += size;
    }
    Ok(out)
}

/// Inspect `src` and, for FLAC-in-MP4, write a plain FLAC file to `dst`.
/// Streams the audio so memory use stays small even for 24-bit albums.
pub fn convert<R: Read + Seek, W: Write>(src: &mut R, dst: &mut W) -> Result<Content> {
    let mut magic = [0u8; 4];
    src.seek(SeekFrom::Start(0))?;
    if src.read(&mut magic)? == 4 && &magic == b"fLaC" {
        return Ok(Content::Flac);
    }
    let top = top_level(src)?;
    let moov = top.iter().find(|b| &b.kind == b"moov").ok_or_else(|| anyhow!("not an MP4 file (no moov box)"))?;
    let mut moov_body = vec![0u8; moov.len as usize];
    src.seek(SeekFrom::Start(moov.start))?;
    src.read_exact(&mut moov_body)?;
    let (fourcc, entry) = sample_entry(&moov_body)?;
    if &fourcc != b"fLaC" {
        return Ok(Content::Mp4Other(String::from_utf8_lossy(&fourcc).trim().to_string()));
    }
    let meta = dfla_blocks(&entry)?;
    let mdats: Vec<&TopBox> = top.iter().filter(|b| &b.kind == b"mdat" && b.len > 0).collect();
    let first = mdats.first().ok_or_else(|| anyhow!("no audio data in MP4"))?;
    // FLAC frames start with the 14-bit sync code 0b11111111_111110xx.
    let mut sync = [0u8; 2];
    src.seek(SeekFrom::Start(first.start))?;
    src.read_exact(&mut sync)?;
    if !(sync[0] == 0xFF && sync[1] & 0xFE == 0xF8) {
        bail!("audio data does not start with a FLAC frame");
    }
    dst.write_all(b"fLaC")?;
    dst.write_all(&meta)?;
    for b in mdats {
        src.seek(SeekFrom::Start(b.start))?;
        let copied = std::io::copy(&mut (&mut *src).take(b.len), dst)?;
        if copied != b.len {
            bail!("truncated mdat box");
        }
    }
    dst.flush()?;
    Ok(Content::Mp4Flac)
}

/// Convert the file at `path` in place when it is FLAC-in-MP4.
/// Returns the final path (`.flac`, or `.m4a` for other codecs).
pub fn finalize_audio_file(path: &std::path::Path) -> Result<std::path::PathBuf> {
    let tmp = path.with_extension("tmp.flac");
    let result = {
        let mut src = std::io::BufReader::new(std::fs::File::open(path)?);
        let mut dst = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        convert(&mut src, &mut dst)
    };
    match result {
        Ok(Content::Mp4Flac) => {
            let target = path.with_extension("flac");
            std::fs::rename(&tmp, &target)?;
            if target != path {
                let _ = std::fs::remove_file(path);
            }
            Ok(target)
        }
        Ok(Content::Flac) => {
            let _ = std::fs::remove_file(&tmp);
            let target = path.with_extension("flac");
            if target != path {
                std::fs::rename(path, &target)?;
            }
            Ok(target)
        }
        Ok(Content::Mp4Other(_)) => {
            let _ = std::fs::remove_file(&tmp);
            let target = path.with_extension("m4a");
            if target != path {
                std::fs::rename(path, &target)?;
            }
            Ok(target)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn mk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    /// A minimal fragmented "FLAC in MP4" file with two media segments.
    pub fn sample_mp4(fourcc: &[u8; 4]) -> Vec<u8> {
        let streaminfo = [7u8; 34];
        let mut dfla = vec![0, 0, 0, 0];
        dfla.push(0x80); // last block, STREAMINFO
        dfla.extend_from_slice(&(34u32).to_be_bytes()[1..]);
        dfla.extend_from_slice(&streaminfo);
        let mut entry = vec![0u8; 28];
        entry.extend(mk(b"dfLa", &dfla));
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(mk(fourcc, &entry));
        let stbl = mk(b"stbl", &mk(b"stsd", &stsd));
        let minf = mk(b"minf", &stbl);
        let mdia = mk(b"mdia", &minf);
        let trak = mk(b"trak", &mdia);
        let mut file = mk(b"ftyp", b"iso6\0\0\0\0");
        file.extend(mk(b"moov", &trak));
        file.extend(mk(b"moof", b"x"));
        file.extend(mk(b"mdat", &[0xFF, 0xF8, 1, 2]));
        file.extend(mk(b"moof", b"y"));
        file.extend(mk(b"mdat", &[0xFF, 0xF8, 3]));
        file
    }

    fn run(input: Vec<u8>) -> (Content, Vec<u8>) {
        let mut out = vec![];
        let c = convert(&mut std::io::Cursor::new(input), &mut out).unwrap();
        (c, out)
    }

    #[test]
    fn extracts_flac_from_fragmented_mp4() {
        let (c, out) = run(sample_mp4(b"fLaC"));
        assert_eq!(c, Content::Mp4Flac);
        assert_eq!(&out[..4], b"fLaC");
        assert_eq!(out[4], 0x80);
        assert_eq!(&out[8..42], &[7u8; 34]);
        assert_eq!(&out[42..], &[0xFF, 0xF8, 1, 2, 0xFF, 0xF8, 3]);
    }

    #[test]
    fn detects_aac() {
        assert_eq!(run(sample_mp4(b"mp4a")).0, Content::Mp4Other("mp4a".into()));
    }

    #[test]
    fn plain_flac_passthrough() {
        assert_eq!(run(b"fLaC\0\0\0\0".to_vec()).0, Content::Flac);
    }

    fn ffmpeg(args: &[&str]) -> bool {
        std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .status()
            .is_ok_and(|s| s.success())
    }

    fn pcm_md5(path: &std::path::Path) -> String {
        let out = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(path)
            .args(["-map", "0:a", "-f", "md5", "-"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Real fragmented MP4 made by ffmpeg, like Tidal's DASH hi-res segments.
    #[test]
    fn real_fragmented_mp4_decodes_identically() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("ffmpeg not found, skipping");
            return;
        }
        for (rate, fmt) in [("44100", "s16"), ("96000", "s32")] {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("src.flac");
            let mp4 = dir.path().join("01. Song v1.2.m4a");
            let src_s = src.to_str().unwrap();
            let mut args = vec!["-f", "lavfi", "-i", "sine=frequency=440:duration=3", "-ac", "2", "-ar", rate, "-sample_fmt", fmt];
            if fmt == "s32" {
                args.extend(["-bits_per_raw_sample", "24"]);
            }
            args.extend(["-c:a", "flac", src_s]);
            assert!(ffmpeg(&args));
            assert!(ffmpeg(&[
                "-i",
                src_s,
                "-c:a",
                "copy",
                "-strict",
                "-2",
                "-f",
                "mp4",
                "-movflags",
                "+frag_keyframe+empty_moov+default_base_moof",
                "-frag_duration",
                "500000",
                mp4.to_str().unwrap(),
            ]));
            let out = finalize_audio_file(&mp4).unwrap();
            assert_eq!(out.file_name().unwrap().to_str().unwrap(), "01. Song v1.2.flac");
            assert!(!mp4.exists());
            let bytes = std::fs::read(&out).unwrap();
            assert_eq!(&bytes[..4], b"fLaC");
            assert_eq!(pcm_md5(&src), pcm_md5(&out), "decoded audio differs at {rate} Hz");
        }
    }
}
